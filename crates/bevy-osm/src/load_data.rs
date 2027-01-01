use crate::{
    RootTileZoom,
    assets::mvt::MVTAsset,
    building::{
        build_building_mesh, build_facade_mesh, build_textured_roof_mesh, polygon_building,
    },
    cache::{
        MAX_ELEVATION_TILE_ZOOM, MAX_VECTOR_TILE_ZOOM, load_elevation_for_chunk,
        load_raster_tile_for_chunk, load_vector_tile_for_chunk,
    },
    chunk::Chunk,
    config::OSMConfig,
    elevation::{
        TILE_VERTEX_COUNT, get_elevation_local, get_elevation_local_for_chunk,
        spawn_elevation_meshes,
    },
    lighting::{LightMeshes, redundant_airport_polygon},
    material::{
        MapMaterialHandle, MapMeshHandle, building_textures, road_texture, roof_texture_scale,
    },
    mesh::{BuildInstruction, Shape, StrokeInstruction, spawn_stroke_mesh},
    schema::layer::OMTLayer,
    tag::Tag,
    theme::get_way_build_instruction_openfreemap_for_chunk,
    traffic::{TrafficKind, clip_segment, traffic_line},
    water::MapWaterMaterial,
};
use bevy::{
    camera::primitives::MeshAabb,
    ecs::{system::SystemState, world::CommandQueue},
    light::NotShadowCaster,
    mesh::VertexAttributeValues,
    prelude::*,
    tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future},
};
use bevy_terrain::quadtree::{ChunkLoaded, QuadTreeNodeComponent};
use lyon::math::Point;
use std::collections::HashMap;

#[derive(Component)]
pub struct ComputeTransform(pub Task<CommandQueue>);

#[derive(Component)]
pub struct ComputeVectorTile(pub Task<CommandQueue>);

#[derive(Component)]
pub struct OSMStroke;

#[derive(Component)]
pub struct OSMBuilding;

#[derive(Component)]
pub struct OSMLight;

#[derive(Component)]
pub struct OSMBuildingLight;

#[derive(Debug, PartialEq, Eq, Hash, Clone, Copy)]
enum BuildingSurface {
    Default,
    Facade(usize),
    Roof(usize),
}

fn apply_building_tint(mesh: &mut Mesh, tags: &[Tag], seed: u32) {
    let has_colour = tags
        .iter()
        .any(|tag| matches!(tag.key.as_str(), "building:colour" | "colour"));
    let brightness = if has_colour {
        1.0
    } else {
        0.9 + (seed % 21) as f32 * 0.01
    };
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_COLOR,
        vec![[brightness, brightness, brightness, 1.0]; mesh.count_vertices()],
    );
}

fn merge_building_meshes(buildings: Vec<(Mesh, BuildingSurface)>) -> Vec<(Mesh, BuildingSurface)> {
    let mut merged: HashMap<BuildingSurface, Mesh> = HashMap::new();
    for (mesh, surface) in buildings {
        if let Some(existing) = merged.get_mut(&surface) {
            existing
                .merge(&mesh)
                .expect("could not merge building meshes");
        } else {
            merged.insert(surface, mesh);
        }
    }
    merged
        .into_iter()
        .map(|(surface, mut mesh)| {
            if surface != BuildingSurface::Default
                && let Err(error) = mesh.generate_tangents()
            {
                warn!("Could not generate OSM building tangents: {error}");
            }
            (mesh, surface)
        })
        .collect()
}

pub fn insert_chunks_from_quadtree(
    mut commands: Commands,
    nodes_to_load: Query<(Entity, &QuadTreeNodeComponent), Without<Chunk>>,
    asset_server: Res<AssetServer>,
    config: Res<OSMConfig>,
    root_zoom: Res<RootTileZoom>,
) {
    nodes_to_load.iter().for_each(|(entity, node)| {
        let zxy = (node.lod + root_zoom.0, node.x, node.y);
        let (z, x, y) = zxy;

        commands.entity(entity).insert(Chunk {
            z: z as i8,
            x,
            y,
            elevation_zoom: z.min(MAX_ELEVATION_TILE_ZOOM),
            elevation: load_elevation_for_chunk(zxy, &asset_server),
            raster: if config.vector_ground {
                asset_server.load("osm/empty-tile.webp")
            } else {
                load_raster_tile_for_chunk(zxy, &config, &asset_server)
            },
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
    water_material: Res<MapWaterMaterial>,
    mut chunks_to_load: Query<(Entity, &mut Chunk), Without<ChunkLoaded>>,
    asset_server: Res<AssetServer>,
    images: Res<Assets<Image>>,
    mvt_assets: Res<Assets<MVTAsset>>,
    config: Res<OSMConfig>,
) {
    chunks_to_load.iter_mut().for_each(|(entity, mut chunk)| {
        if let Some(bevy::asset::LoadState::Failed(error)) =
            asset_server.get_load_state(chunk.elevation.id())
            && matches!(
                error.as_ref(),
                bevy::asset::AssetLoadError::AssetReaderError(
                    bevy::asset::io::AssetReaderError::NotFound(_)
                )
            )
            && chunk.elevation_zoom > 0
        {
            chunk.elevation_zoom -= 1;
            let shift = chunk.z as u8 - chunk.elevation_zoom;
            let parent = (chunk.elevation_zoom, chunk.x >> shift, chunk.y >> shift);
            warn!(
                "Elevation for chunk {}/{}/{} was not found; loading parent {}/{}/{}",
                chunk.z, chunk.x, chunk.y, parent.0, parent.1, parent.2
            );
            chunk.elevation = load_elevation_for_chunk(parent, &asset_server);
            return;
        }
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
                &water_material,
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

fn overzoom_traffic_strokes(points: &[Point], chunk: &Chunk) -> Vec<Vec<Point>> {
    let mut points = points.to_vec();
    remap_to_chunk(&mut points, chunk);
    let mut strokes: Vec<Vec<Point>> = Vec::new();
    for pair in points.windows(2) {
        let start = Vec2::new(pair[0].x, pair[0].y);
        let end = Vec2::new(pair[1].x, pair[1].y);
        let Some((start, end)) = clip_segment(start, end) else {
            continue;
        };
        let start = Point::new(start.x, start.y);
        let end = Point::new(end.x, end.y);
        if let Some(stroke) = strokes.last_mut()
            && stroke.last() == Some(&start)
        {
            stroke.push(end);
        } else {
            strokes.push(vec![start, end]);
        }
    }
    strokes
}

fn stroke_elevation(position: Vec3, heightmap: &Image, chunk: &Chunk, clipped: bool) -> f32 {
    let sample = if clipped {
        Vec3::new(
            position.x.clamp(-0.5, 0.5),
            position.y,
            position.z.clamp(-0.5, 0.5),
        )
    } else {
        position
    };
    get_elevation_for_chunk(sample, heightmap, chunk).unwrap_or(0.0) + 1.0
}

fn overzoom_stroke_width(width: f32, zoom: u8) -> f32 {
    width * (1 << zoom.saturating_sub(MAX_VECTOR_TILE_ZOOM)) as f32
}

fn traffic_road_width(width: f32, chunk: &Chunk) -> f32 {
    let width = overzoom_stroke_width(width, chunk.z as u8);
    let size = chunk.get_size_in_meters().min_element();
    if !size.is_finite() || size <= 0.0 {
        warn!(
            "Cannot determine traffic road width for chunk ({}, {}, {})",
            chunk.z, chunk.x, chunk.y
        );
        return width;
    }
    width.max(5.5 / size)
}

fn is_underground(tags: &[Tag]) -> bool {
    tags.iter().any(|tag| match tag.key.as_str() {
        "brunnel" => tag.val == "tunnel",
        "tunnel" | "covered" | "indoor" => !matches!(tag.val.as_str(), "no" | "false" | "0"),
        "location" => tag.val == "underground",
        "layer" | "level" => tag.val.parse::<i32>().is_ok_and(|level| level < 0),
        _ => false,
    })
}

fn extra_textured_stroke(
    tags: &[Tag],
    layer: &OMTLayer,
    polygon: &[Point],
) -> Option<BuildInstruction> {
    let supported = *layer == OMTLayer::Transportation
        && tags.iter().any(|tag| {
            tag.key == "class"
                && matches!(
                    tag.val.as_str(),
                    "path" | "service" | "track" | "tertiary" | "trunk"
                )
        });
    (supported && !is_underground(tags)).then(|| {
        BuildInstruction::Stroke(StrokeInstruction {
            color: Color::WHITE,
            width: 3.0 / 4096.0,
            polygon: polygon.to_vec(),
        })
    })
}

#[expect(clippy::too_many_arguments)]
pub fn load_chunk(
    commands: &mut Commands,
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<StandardMaterial>>,
    map_materials: &Res<MapMaterialHandle>,
    _map_meshes: &Res<MapMeshHandle>,
    water_material: &Res<MapWaterMaterial>,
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
        .tile
        .clone();

    let terrain_material = spawn_elevation_meshes(
        commands,
        meshes,
        materials,
        &heightmap,
        chunk_entity,
        chunk.clone(),
        config,
    );
    let thread_pool = AsyncComputeTaskPool::get();
    let building_material = map_materials.unknown_building.clone();
    let facade_materials = map_materials.textured_facades.clone();
    let roof_materials = map_materials.textured_roofs.clone();
    let road_materials = map_materials.textured_roads.clone();
    let light_materials = map_materials.lights.clone();
    let window_material = map_materials.windows.clone();
    let strokes_visible = config.strokes_visible;
    let buildings_visible = config.buildings_visible;
    let lights_visible = config.lights_visible;
    let textured_buildings = config.textured_buildings;
    let textured_surfaces = config.textured_surfaces;
    let vector_entity = commands.spawn_empty().id();
    let vector_chunk = chunk.clone();
    let water_material = water_material.0.clone();
    let vector_ground = config.vector_ground;

    let vector_task = thread_pool.spawn(async move {
        let mut computed_strokes: Vec<(Mesh, Option<usize>)> = Vec::new();
        let mut computed_buildings: Vec<(Mesh, BuildingSurface)> = Vec::new();
        let mut lights = LightMeshes::default();

        let water_mesh = if vector_chunk.z >= 9 {
            crate::water::build_water_mesh(&mvt, &vector_chunk, &heightmap)
        } else {
            None
        };
        let ground_image =
            vector_ground.then(|| crate::ground::build_ground_image(&mvt, &vector_chunk));
        if vector_chunk.z < 9 && lights_visible {
            for settlement in &mvt.settlements {
                lights.settlement(
                    settlement.position,
                    settlement.rank,
                    &vector_chunk,
                    &heightmap,
                );
            }
        }
        for (tags, layer, source_polygon) in &mvt.instructions {
            if vector_chunk.z < 9 {
                continue;
            }
            let mut light_polygon = source_polygon.clone();
            remap_to_chunk(&mut light_polygon, &vector_chunk);
            let overzoom = (vector_chunk.z as u8).saturating_sub(MAX_VECTOR_TILE_ZOOM);
            let source_size = vector_chunk.get_size_in_meters() * (1 << overzoom) as f32;
            if !redundant_airport_polygon(
                tags,
                layer,
                source_polygon,
                &mvt.instructions,
                source_size,
            ) {
                lights.path(tags, layer, &light_polygon, &vector_chunk, &heightmap);
            }
            if *layer == crate::schema::layer::OMTLayer::Aeroway
                && tags
                    .iter()
                    .any(|tag| tag.key == "class" && tag.val == "apron")
            {
                lights.apron(tags, &light_polygon, &vector_chunk, &heightmap);
            }
            if textured_surfaces && *layer == OMTLayer::Transportation && is_underground(tags) {
                continue;
            }
            let route = traffic_line(tags, layer, source_polygon);
            let road_traffic = route
                .as_ref()
                .is_some_and(|line| line.kind == TrafficKind::Road);
            let clipped_traffic = vector_chunk.z as u8 > MAX_VECTOR_TILE_ZOOM && route.is_some();
            let polygons = if clipped_traffic {
                overzoom_traffic_strokes(source_polygon, &vector_chunk)
            } else {
                let mut polygon = source_polygon.clone();
                if !overzoom_polygon(&mut polygon, &vector_chunk) {
                    continue;
                }
                vec![polygon]
            };
            let instructions = polygons.into_iter().flat_map(|polygon| {
                let extra = (textured_surfaces || road_traffic)
                    .then(|| extra_textured_stroke(tags, layer, &polygon))
                    .flatten();
                if let Some(mut extra) = extra {
                    if !textured_surfaces && let BuildInstruction::Stroke(stroke) = &mut extra {
                        stroke.color = Color::linear_rgb(0.3, 0.3, 0.3);
                    }
                    vec![extra]
                } else {
                    get_way_build_instruction_openfreemap_for_chunk(
                        tags.clone(),
                        layer.clone(),
                        polygon,
                        &heightmap,
                        &vector_chunk,
                    )
                }
            });
            for a in instructions {
                match a {
                    BuildInstruction::Light(_) => {}
                    BuildInstruction::Stroke(mut stroke) if stroke.polygon.len() >= 2 => {
                        let road = textured_surfaces.then(|| road_texture(tags));
                        if road_traffic {
                            stroke.width = traffic_road_width(stroke.width, &vector_chunk);
                        } else if road.is_some() {
                            stroke.width =
                                overzoom_stroke_width(stroke.width, vector_chunk.z as u8);
                        }
                        if road.is_some() {
                            stroke.color = Color::WHITE;
                        }
                        let width = stroke.width * vector_chunk.get_size_in_meters().x;
                        let mut mesh = spawn_stroke_mesh(stroke.polygon.clone(), stroke);
                        if let Some(VertexAttributeValues::Float32x3(positions)) =
                            mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION)
                        {
                            for position in positions {
                                position[1] = stroke_elevation(
                                    Vec3::new(position[0], 0.0, position[2]),
                                    &heightmap,
                                    &vector_chunk,
                                    clipped_traffic,
                                );
                            }
                        }
                        if let Some(index) = road {
                            let size = vector_chunk.get_size_in_meters().x;
                            let length_scale = match index {
                                4 => 4.0,
                                5 | 6 => width.max(0.1),
                                7 => (width * 4.0).max(0.1),
                                8 => 6.0,
                                11 => 8.0,
                                12 | 14 => 10.0,
                                13 => 20.0,
                                _ => 12.0,
                            };
                            if let Some(VertexAttributeValues::Float32x2(uvs)) =
                                mesh.attribute_mut(Mesh::ATTRIBUTE_UV_0)
                            {
                                for uv in uvs {
                                    if matches!(index, 4 | 8 | 11..=14) {
                                        uv[0] *= width / length_scale;
                                    }
                                    uv[1] *= size / length_scale;
                                }
                            }
                            let count = mesh.count_vertices();
                            mesh.insert_attribute(
                                Mesh::ATTRIBUTE_NORMAL,
                                vec![[0.0, 1.0, 0.0]; count],
                            );
                            if let Err(error) = mesh.generate_tangents() {
                                warn!("Could not generate OSM road tangents: {error}");
                            }
                            if index == 7 {
                                computed_strokes
                                    .push((mesh.clone().translated_by(Vec3::Y * 0.02), Some(9)));
                                computed_strokes
                                    .push((mesh.clone().translated_by(Vec3::Y * 0.04), Some(10)));
                            }
                        }
                        computed_strokes.push((mesh, road));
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
                        if textured_buildings {
                            let anchor = source_polygon[0];
                            let overzoom =
                                (vector_chunk.z as u8).saturating_sub(MAX_VECTOR_TILE_ZOOM);
                            let mut seed = (anchor.x * 4096.0) as i32 as u32;
                            seed =
                                seed.wrapping_mul(0x9e3779b1) ^ (anchor.y * 4096.0) as i32 as u32;
                            seed =
                                seed.wrapping_mul(0x85ebca6b) ^ (vector_chunk.x >> overzoom) as u32;
                            seed =
                                seed.wrapping_mul(0xc2b2ae35) ^ (vector_chunk.y >> overzoom) as u32;
                            seed ^= seed >> 16;
                            let (wall, window, roof, has_windows) =
                                building_textures(tags, building.height, seed as usize);
                            let size = vector_chunk.get_size_in_meters();
                            for (windows, index) in [(false, wall), (true, window)] {
                                if let Some(mut mesh) =
                                    build_facade_mesh(&building_polygon, size, windows, has_windows)
                                {
                                    apply_building_tint(&mut mesh, tags, seed);
                                    computed_buildings.push((
                                        mesh.translated_by(Vec3::Y * base),
                                        BuildingSurface::Facade(index * 2 + (seed as usize % 2)),
                                    ));
                                }
                            }
                            let mut mesh = build_textured_roof_mesh(
                                &building_polygon,
                                size,
                                roof_texture_scale(roof),
                            );
                            apply_building_tint(&mut mesh, tags, seed);
                            computed_buildings.push((
                                mesh.translated_by(Vec3::Y * base),
                                BuildingSurface::Roof(roof),
                            ));
                        } else {
                            computed_buildings.push((
                                build_building_mesh(&building_polygon)
                                    .translated_by(Vec3::Y * base),
                                BuildingSurface::Default,
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }
        let (lights, windows, floods) = lights.into_meshes();

        let merged_buildings = merge_building_meshes(computed_buildings);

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

            let water_handle = water_mesh.map(|mesh| meshes.add(mesh));
            let stroke_handles: Vec<_> = computed_strokes
                .into_iter()
                .map(|(mesh, road)| (meshes.add(mesh), road))
                .collect();

            let building_handles: Vec<_> = merged_buildings
                .into_iter()
                .filter_map(|(mesh, surface)| {
                    // Attach bounds before the renderer extracts the mesh.
                    let Some(bounds) = mesh.compute_aabb() else {
                        warn!("Ignoring OSM building mesh without bounds");
                        return None;
                    };
                    let material = match surface {
                        BuildingSurface::Default => building_material.clone(),
                        BuildingSurface::Facade(index) => facade_materials[index].clone(),
                        BuildingSurface::Roof(index) => roof_materials[index].clone(),
                    };
                    Some((Mesh3d(meshes.add(mesh)), bounds, material))
                })
                .collect();

            if let Some(image) = ground_image {
                let image = world.resource_mut::<Assets<Image>>().add(image);
                if let Some(mut material) = world
                    .resource_mut::<Assets<StandardMaterial>>()
                    .get_mut(&terrain_material)
                {
                    material.base_color_texture = Some(image);
                } else {
                    warn!("Ignoring OSM ground image without terrain material");
                }
            }

            if let Some(handle) = water_handle {
                let water = world
                    .spawn((
                        Mesh3d(handle),
                        MeshMaterial3d(water_material),
                        NotShadowCaster,
                    ))
                    .id();
                world.entity_mut(chunk_entity).add_child(water);
            }
            for (handle, road) in stroke_handles {
                let stroke = world
                    .spawn((
                        Mesh3d(handle),
                        MeshMaterial3d(road.map_or_else(
                            || building_material.clone(),
                            |index| road_materials[index].clone(),
                        )),
                        if strokes_visible {
                            Visibility::Visible
                        } else {
                            Visibility::Hidden
                        },
                        Shape,
                        OSMStroke,
                        NotShadowCaster,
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
                        NotShadowCaster,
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
                        NotShadowCaster,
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
                    elevation_zoom: 12,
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
    use bevy::{
        asset::RenderAssetUsages,
        render::render_resource::{Extent3d, TextureDimension, TextureFormat},
    };
    use lyon::math::point;

    #[test]
    fn overzoom_traffic_strokes_cover_each_crossed_child() {
        let mut chunk = Chunk {
            x: 2,
            y: 2,
            z: 15,
            elevation_zoom: 12,
            elevation: Handle::default(),
            raster: Handle::default(),
            vector: Handle::default(),
        };
        let line = [point(-0.25, -0.25), point(0.25, -0.25)];
        assert_eq!(
            overzoom_traffic_strokes(&line, &chunk),
            [vec![point(0.0, 0.0), point(0.5, 0.0)]]
        );
        chunk.x += 1;
        assert_eq!(
            overzoom_traffic_strokes(&line, &chunk),
            [vec![point(-0.5, 0.0), point(0.0, 0.0)]]
        );
        chunk.y += 1;
        assert!(overzoom_traffic_strokes(&line, &chunk).is_empty());
    }

    #[test]
    fn clipped_stroke_vertices_sample_the_edge_elevation() {
        let chunk = Chunk {
            x: 2,
            y: 2,
            z: 15,
            elevation_zoom: 12,
            elevation: Handle::default(),
            raster: Handle::default(),
            vector: Handle::default(),
        };
        let heightmap = Image::new_fill(
            Extent3d {
                width: 512,
                height: 512,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            &[128, 42, 128, 255],
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::default(),
        );
        let height = stroke_elevation(Vec3::new(0.51, 0.0, 0.0), &heightmap, &chunk, true);
        assert!((height - 43.5).abs() < 0.01);
    }

    #[test]
    fn traffic_roads_are_wide_enough_for_opposing_vehicles() {
        let chunk = Chunk {
            x: 2,
            y: 2,
            z: 15,
            elevation_zoom: 12,
            elevation: Handle::default(),
            raster: Handle::default(),
            vector: Handle::default(),
        };
        let size = chunk.get_size_in_meters().min_element();
        assert!((traffic_road_width(3.0 / 4096.0, &chunk) * size - 5.5).abs() < 0.01);
        assert!(traffic_road_width(1.0, &chunk) > 1.0);
    }

    #[test]
    fn building_tint_is_stable_and_skips_explicit_colour() {
        let tinted = |seed, tags: &[Tag]| {
            let mut mesh = Mesh::new(bevy::mesh::PrimitiveTopology::TriangleList, default());
            mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0, 0.0, 0.0]]);
            apply_building_tint(&mut mesh, tags, seed);
            match mesh.attribute(Mesh::ATTRIBUTE_COLOR).unwrap() {
                VertexAttributeValues::Float32x4(colors) => colors[0],
                _ => panic!("expected building tint"),
            }
        };
        assert_eq!(tinted(0, &[]), tinted(0, &[]));
        assert_ne!(tinted(0, &[]), tinted(20, &[]));
        assert_eq!(
            tinted(
                0,
                &[Tag {
                    key: "building:colour".into(),
                    val: "red".into(),
                }]
            ),
            [1.0; 4]
        );
    }

    #[test]
    fn building_meshes_keep_their_surface_materials() {
        let mesh = || Mesh::new(bevy::mesh::PrimitiveTopology::TriangleList, default());
        let with_facades = merge_building_meshes(vec![
            (mesh(), BuildingSurface::Default),
            (mesh(), BuildingSurface::Facade(0)),
            (mesh(), BuildingSurface::Roof(1)),
        ]);
        assert!(
            with_facades
                .iter()
                .any(|(_, surface)| *surface == BuildingSurface::Default)
        );
        assert!(
            with_facades
                .iter()
                .any(|(_, surface)| *surface == BuildingSurface::Facade(0))
        );
        assert!(
            with_facades
                .iter()
                .any(|(_, surface)| *surface == BuildingSurface::Roof(1))
        );
        let untextured = merge_building_meshes(vec![(mesh(), BuildingSurface::Default)]);
        assert_eq!(untextured.len(), 1);
        assert_eq!(untextured[0].1, BuildingSurface::Default);
    }

    #[test]
    fn extra_paths_exclude_underground_features() {
        let tag = |key: &str, val: &str| Tag {
            key: key.into(),
            val: val.into(),
        };
        let path = vec![lyon::math::point(0.0, 0.0), lyon::math::point(0.1, 0.0)];
        assert!(
            extra_textured_stroke(&[tag("class", "path")], &OMTLayer::Transportation, &path)
                .is_some()
        );
        assert!(
            extra_textured_stroke(
                &[tag("class", "path"), tag("tunnel", "yes")],
                &OMTLayer::Transportation,
                &path
            )
            .is_none()
        );
        assert!(
            extra_textured_stroke(&[tag("class", "primary")], &OMTLayer::Transportation, &path)
                .is_none()
        );
    }

    #[test]
    fn textured_stroke_width_tracks_overzoomed_geometry() {
        let width = 7.0 / 4096.0;
        assert_eq!(overzoom_stroke_width(width, MAX_VECTOR_TILE_ZOOM), width);
        assert_eq!(
            overzoom_stroke_width(width, MAX_VECTOR_TILE_ZOOM + 2),
            4.0 * width
        );
    }
}
