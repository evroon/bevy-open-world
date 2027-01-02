//! Surface traffic route information extracted from vector tiles.

use bevy::prelude::*;
use bevy_terrain::quadtree::{ChunkLoaded, QuadTreeNodeComponent};
use geo::Contains;
use lyon::math::Point;
use std::collections::HashMap;

use crate::{
    assets::mvt::MVTAsset, cache::MAX_VECTOR_TILE_ZOOM, chunk::Chunk,
    load_data::get_elevation_for_chunk, schema::layer::OMTLayer, tag::Tag,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub enum TrafficKind {
    Road,
    Rail,
    Ferry,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    Both,
    Forward,
    Reverse,
}

#[derive(Clone, Debug)]
pub struct TrafficLine {
    pub points: Vec<Vec2>,
    pub kind: TrafficKind,
    pub direction: Direction,
    pub speed: f32,
    pub layer: i8,
    pub service: bool,
    pub restricted: bool,
}

fn tag<'a>(tags: &'a [Tag], key: &str) -> Option<&'a str> {
    tags.iter()
        .find(|tag| tag.key == key)
        .map(|tag| tag.val.as_str())
}

pub fn traffic_line(tags: &[Tag], layer: &OMTLayer, points: &[Point]) -> Option<TrafficLine> {
    if *layer != OMTLayer::Transportation || points.len() < 2 {
        return None;
    }
    if matches!(tag(tags, "access"), Some("no"))
        || matches!(tag(tags, "brunnel"), Some("tunnel"))
        || matches!(tag(tags, "tunnel"), Some("yes" | "1" | "true"))
    {
        return None;
    }
    let class = tag(tags, "class")?;
    let (kind, default_kmh) = match class {
        "motorway" => (TrafficKind::Road, 110.0),
        "trunk" => (TrafficKind::Road, 90.0),
        "primary" => (TrafficKind::Road, 70.0),
        "secondary" => (TrafficKind::Road, 60.0),
        "tertiary" => (TrafficKind::Road, 50.0),
        "minor" => (TrafficKind::Road, 35.0),
        "service" => (TrafficKind::Road, 20.0),
        "track" => (TrafficKind::Road, 15.0),
        "rail" => (TrafficKind::Rail, 80.0),
        "ferry" => (TrafficKind::Ferry, 25.0),
        _ => return None,
    };
    if kind == TrafficKind::Road && tag(tags, "motor_vehicle") == Some("no") {
        return None;
    }
    let direction = match tag(tags, "oneway") {
        Some("-1" | "reverse") => Direction::Reverse,
        Some("1" | "yes" | "true") => Direction::Forward,
        Some("0" | "no" | "false") => Direction::Both,
        _ if tag(tags, "junction") == Some("roundabout") => Direction::Forward,
        _ => Direction::Both,
    };
    let speed = tag(tags, "maxspeed")
        .and_then(parse_speed_kmh)
        .unwrap_or(default_kmh)
        / 3.6;
    let layer = tag(tags, "layer")
        .and_then(|value| value.parse().ok())
        .unwrap_or(if tag(tags, "brunnel") == Some("bridge") {
            1
        } else {
            0
        });
    Some(TrafficLine {
        points: points
            .iter()
            .map(|point| Vec2::new(point.x, point.y))
            .collect(),
        kind,
        direction,
        speed,
        layer,
        service: class == "service",
        restricted: tag(tags, "access") == Some("private"),
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
struct Node {
    x: i32,
    z: i32,
    layer: i8,
    kind: TrafficKind,
}

impl Node {
    fn new(position: Vec3, layer: i8, kind: TrafficKind) -> Self {
        Self {
            x: (position.x * 2.0).round() as i32,
            z: (position.z * 2.0).round() as i32,
            layer,
            kind,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
struct EdgeId(Node, Node);

#[derive(Clone, Copy, Debug)]
struct Edge {
    id: EdgeId,
    start: Vec3,
    end: Vec3,
    speed: f32,
    airport: bool,
}

#[derive(Component, Default)]
struct TrafficTile {
    z: i8,
    x: i32,
    y: i32,
    edges: Vec<Edge>,
}

#[derive(Resource, Default)]
struct TrafficGraph {
    edges: HashMap<EdgeId, Edge>,
    outgoing: HashMap<Node, Vec<EdgeId>>,
}

/// Override the sun-based lighting state for fixed-time scenes.
#[derive(Resource, Clone, Copy)]
pub enum TrafficLighting {
    Day,
    Twilight,
    Night,
}

pub struct TrafficPlugin;

impl Plugin for TrafficPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<TrafficGraph>()
            .add_systems(Startup, setup_vehicles)
            .add_systems(
                Update,
                (
                    collect_traffic_tiles,
                    rebuild_traffic_graph,
                    spawn_vehicles,
                    move_vehicles,
                )
                    .chain(),
            )
            .add_systems(
                PostUpdate,
                update_vehicle_visibility.after(TransformSystems::Propagate),
            );
    }
}

const MAX_VEHICLES: usize = 4096;
const MAX_SEGMENTS: usize = 50_000;
const TRAFFIC_RANGE: f32 = 15_000.0;
const BAND_LIMITS: [(f32, usize); 5] = [
    (500.0, 768),
    (2_000.0, 1536),
    (5_000.0, 1024),
    (10_000.0, 512),
    (TRAFFIC_RANGE, 256),
];

#[derive(Resource)]
struct VehicleAssets {
    body: Handle<Mesh>,
    roof: Handle<Mesh>,
    paired_lights: Handle<Mesh>,
    single_light: Handle<Mesh>,
    marker: Handle<Mesh>,
    colors: Vec<Handle<StandardMaterial>>,
    marker_colors: Vec<Handle<StandardMaterial>>,
    front: Handle<StandardMaterial>,
    back: Handle<StandardMaterial>,
}

#[derive(Component)]
struct Vehicle {
    edge: EdgeId,
    progress: f32,
    hops: u32,
    width: f32,
    pending_time: f32,
    visuals: [Entity; 7],
}

/// Marks a simulated surface vehicle.
#[derive(Component)]
pub struct TrafficVehicle;

fn setup_vehicles(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let body = meshes.add(Cuboid::new(1.0, 1.0, 1.0));
    let mut roof = Mesh::from(Cuboid::new(1.0, 1.0, 1.0));
    if let Some(bevy::mesh::VertexAttributeValues::Float32x3(vertices)) =
        roof.attribute_mut(Mesh::ATTRIBUTE_POSITION)
    {
        for vertex in vertices {
            if vertex[1] > 0.0 {
                vertex[0] *= 0.75;
                vertex[2] *= 0.65;
            }
        }
    }
    roof.duplicate_vertices();
    roof.compute_flat_normals();
    let light = Mesh::from(Cuboid::new(0.3, 0.18, 0.08));
    let mut pair = light.clone().translated_by(Vec3::X * -0.36);
    pair.merge(&light.clone().translated_by(Vec3::X * 0.36))
        .expect("matching vehicle light meshes");
    let palette = [
        Color::srgb(0.85, 0.85, 0.82),
        Color::srgb(0.12, 0.12, 0.13),
        Color::srgb(0.45, 0.47, 0.49),
        Color::srgb(0.14, 0.24, 0.42),
        Color::srgb(0.56, 0.07, 0.06),
        Color::srgb(0.86, 0.68, 0.12),
    ];
    let colors = palette
        .into_iter()
        .map(|base_color| {
            materials.add(StandardMaterial {
                base_color,
                perceptual_roughness: 0.7,
                ..default()
            })
        })
        .collect();
    let marker_colors = palette
        .into_iter()
        .map(|base_color| {
            materials.add(StandardMaterial {
                base_color,
                unlit: true,
                ..default()
            })
        })
        .collect();
    let front = materials.add(StandardMaterial {
        base_color: Color::WHITE,
        emissive: LinearRgba::rgb(20.0, 20.0, 17.0),
        unlit: true,
        ..default()
    });
    let back = materials.add(StandardMaterial {
        base_color: Color::srgb(1.0, 0.02, 0.01),
        emissive: LinearRgba::rgb(20.0, 0.02, 0.01),
        unlit: true,
        ..default()
    });
    commands.insert_resource(VehicleAssets {
        body,
        roof: meshes.add(roof),
        paired_lights: meshes.add(pair),
        single_light: meshes.add(light),
        marker: meshes.add(Rectangle::new(1.0, 1.0)),
        colors,
        marker_colors,
        front,
        back,
    });
}

fn edge_seed(id: EdgeId) -> u32 {
    let mut value = (id.0.x as u32).wrapping_mul(0x9e37_79b1)
        ^ (id.0.z as u32).wrapping_mul(0x85eb_ca6b)
        ^ (id.1.x as u32).wrapping_mul(0xc2b2_ae35)
        ^ (id.1.z as u32).wrapping_mul(0x27d4_eb2f);
    value ^= value >> 16;
    value = value.wrapping_mul(0x7feb_352d);
    value ^ (value >> 15)
}

fn segment_id(id: EdgeId) -> EdgeId {
    if id.0 <= id.1 { id } else { EdgeId(id.1, id.0) }
}

fn vehicle_spacing(kind: TrafficKind) -> f32 {
    match kind {
        TrafficKind::Road => 20.0,
        TrafficKind::Rail | TrafficKind::Ferry => 300.0,
    }
}

fn vehicle_position(edge: &Edge, progress: f32) -> Vec3 {
    let position = edge.start.lerp(edge.end, progress);
    if edge.id.0.kind != TrafficKind::Road {
        return position;
    }
    let direction = (edge.end - edge.start).xz().normalize_or_zero();
    position + Vec3::new(direction.y, 0.0, -direction.x) * 1.25
}

fn traffic_band(camera_position: Vec3, position: Vec3) -> Option<usize> {
    let distance_squared = camera_position.distance_squared(position);
    BAND_LIMITS
        .iter()
        .position(|(limit, _)| distance_squared <= limit * limit)
}

fn closest_point_on_edge(edge: &Edge, position: Vec3) -> Vec3 {
    let start = vehicle_position(edge, 0.0);
    let direction = edge.end - edge.start;
    let length_squared = direction.length_squared();
    if length_squared == 0.0 {
        return start;
    }
    let progress = ((position - start).dot(direction) / length_squared).clamp(0.0, 1.0);
    start + direction * progress
}

fn position_in_view(
    camera: &Camera,
    transform: &GlobalTransform,
    position: Vec3,
    margin: f32,
) -> bool {
    camera
        .world_to_viewport(transform, position)
        .is_ok_and(|point| {
            camera.logical_viewport_size().is_some_and(|size| {
                point.x >= -size.x * margin
                    && point.y >= -size.y * margin
                    && point.x < size.x * (1.0 + margin)
                    && point.y < size.y * (1.0 + margin)
            })
        })
}

fn vehicle_candidates(
    graph: &TrafficGraph,
    camera_position: Vec3,
    view: Option<(&Camera, &GlobalTransform)>,
    present: &HashMap<EdgeId, Vec<f32>>,
    mut band_counts: [usize; BAND_LIMITS.len()],
) -> Vec<(EdgeId, f32)> {
    let mut ids: Vec<_> = graph
        .edges
        .iter()
        .filter(|(_, edge)| {
            traffic_band(
                camera_position,
                closest_point_on_edge(edge, camera_position),
            )
            .is_some()
        })
        .map(|(id, _)| *id)
        .collect();
    ids.sort_unstable_by_key(|id| {
        let edge = graph.edges[id];
        let midpoint = (edge.start + edge.end) * 0.5;
        let visible = view
            .is_some_and(|(camera, transform)| position_in_view(camera, transform, midpoint, 0.0));
        (
            !visible,
            traffic_band(camera_position, midpoint),
            edge_seed(*id),
            *id,
        )
    });
    let mut candidates = Vec::new();
    for id in ids {
        let edge = graph.edges[&id];
        let length = edge.start.distance(edge.end);
        let spacing = vehicle_spacing(id.0.kind);
        let expected = length / spacing;
        let count = (expected.floor() as usize
            + usize::from((edge_seed(id) % 10_000) as f32 / 10_000.0 < expected.fract()))
        .min(32);
        for slot in 0..count {
            // Stagger opposite directions rather than spawning them at identical positions.
            let progress = (slot as f32 + 0.35) / count as f32;
            let Some(band) = traffic_band(camera_position, vehicle_position(&edge, progress))
            else {
                continue;
            };
            if band_counts[band] >= BAND_LIMITS[band].1
                || present.get(&id).is_some_and(|positions| {
                    positions
                        .iter()
                        .any(|other| (other - progress).abs() * length < spacing * 0.5)
                })
            {
                continue;
            }
            band_counts[band] += 1;
            candidates.push((id, progress));
        }
    }
    candidates
}

fn spawn_vehicles(
    mut commands: Commands,
    graph: Res<TrafficGraph>,
    assets: Res<VehicleAssets>,
    time: Res<Time>,
    mut elapsed: Local<f32>,
    cameras: Query<(&Camera, &GlobalTransform), With<Camera3d>>,
    vehicles: Query<(Entity, &Vehicle, &GlobalTransform)>,
) {
    *elapsed += time.delta_secs();
    if !graph.is_changed() && *elapsed < 2.0 {
        return;
    }
    *elapsed = 0.0;
    let Some((camera, camera_transform)) = cameras.iter().find(|(camera, _)| camera.is_active)
    else {
        return;
    };
    let camera_position = camera_transform.translation();
    let mut present: HashMap<EdgeId, Vec<f32>> = HashMap::new();
    let mut count = 0;
    let mut band_counts = [0; BAND_LIMITS.len()];
    let mut visible_counts = [0; BAND_LIMITS.len()];
    let mut offscreen: [Vec<Entity>; BAND_LIMITS.len()] = std::array::from_fn(|_| Vec::new());
    for (entity, vehicle, transform) in &vehicles {
        let Some(band) = traffic_band(camera_position, transform.translation()) else {
            commands.entity(entity).despawn();
            continue;
        };
        if band_counts[band] >= BAND_LIMITS[band].1 {
            commands.entity(entity).despawn();
            continue;
        }
        present
            .entry(vehicle.edge)
            .or_default()
            .push(vehicle.progress);
        count += 1;
        band_counts[band] += 1;
        if camera.logical_viewport_size().is_none()
            || position_in_view(camera, camera_transform, transform.translation(), 0.1)
        {
            visible_counts[band] += 1;
        } else {
            offscreen[band].push(entity);
        }
    }
    for entities in &mut offscreen {
        entities.sort_unstable();
    }
    let mut candidate_counts = band_counts;
    for band in 0..BAND_LIMITS.len() {
        let desired_visible = BAND_LIMITS[band].1 * 3 / 4;
        let replaceable = desired_visible
            .saturating_sub(visible_counts[band])
            .min(offscreen[band].len());
        candidate_counts[band] -= replaceable;
    }
    if count >= MAX_VEHICLES && candidate_counts == band_counts {
        return;
    }
    let ids = vehicle_candidates(
        &graph,
        camera_position,
        Some((camera, camera_transform)),
        &present,
        candidate_counts,
    );
    let before = count;
    for (id, progress) in ids {
        let edge = graph.edges[&id];
        let band = traffic_band(camera_position, vehicle_position(&edge, progress))
            .expect("candidate is within traffic range");
        let in_view = position_in_view(
            camera,
            camera_transform,
            vehicle_position(&edge, progress),
            0.0,
        );
        if band_counts[band] >= BAND_LIMITS[band].1 || count >= MAX_VEHICLES {
            if !in_view || visible_counts[band] >= BAND_LIMITS[band].1 * 3 / 4 {
                continue;
            }
            let Some(entity) = offscreen[band].pop() else {
                continue;
            };
            commands.entity(entity).despawn();
            band_counts[band] -= 1;
            count -= 1;
        }
        let seed = edge_seed(id).wrapping_add(progress.to_bits().wrapping_mul(0x9e37_79b1));
        let (width, height, length, color, roof_color) = match id.0.kind {
            TrafficKind::Rail => (3.0, 3.2, 20.0, 0, 2),
            TrafficKind::Ferry => (8.0, 4.0, 25.0, 0, 3),
            TrafficKind::Road if edge.airport => match seed % 3 {
                0 => (2.1, 1.8, 4.8, 5, 5),
                1 => (2.5, 2.8, 7.0, 0, 0),
                _ => (1.8, 1.2, 3.2, 0, 0),
            },
            TrafficKind::Road => match seed % 30 {
                0 => (2.5, 3.0, 9.0, 4, 0),      // fire engine
                1 => (2.1, 2.4, 5.5, 0, 4),      // ambulance
                2 => (2.0, 1.5, 4.6, 3, 0),      // police car
                3..=5 => (2.5, 3.4, 10.0, 0, 0), // truck
                6..=7 => {
                    let color = [0, 3, 5][(seed as usize / 30) % 3];
                    (2.5, 3.0, 11.0, color, color)
                }
                _ => {
                    let color = match (seed / 31) % 100 {
                        0..=31 => 0,
                        32..=52 => 1,
                        53..=75 => 2,
                        76..=86 => 3,
                        87..=97 => 4,
                        _ => 5,
                    };
                    (1.8, 1.2, 4.2, color, color)
                }
            },
        };
        let root = commands
            .spawn((
                TrafficVehicle,
                Transform::from_translation(vehicle_position(&edge, progress)),
                Visibility::Inherited,
            ))
            .id();
        let body = commands
            .spawn((
                Mesh3d(assets.body.clone()),
                MeshMaterial3d(assets.colors[color].clone()),
                Transform::from_xyz(0.0, height * 0.5, 0.0)
                    .with_scale(Vec3::new(width, height, length)),
                Visibility::Inherited,
            ))
            .id();
        let roof = commands
            .spawn((
                Mesh3d(assets.roof.clone()),
                MeshMaterial3d(assets.colors[roof_color].clone()),
                Transform::from_xyz(0.0, height * 1.05, 0.0).with_scale(Vec3::new(
                    width * 0.8,
                    height * 0.5,
                    length * 0.5,
                )),
                Visibility::Inherited,
            ))
            .id();
        let light = |commands: &mut Commands,
                     mesh: &Handle<Mesh>,
                     material: &Handle<StandardMaterial>,
                     z| {
            commands
                .spawn((
                    Mesh3d(mesh.clone()),
                    MeshMaterial3d(material.clone()),
                    Transform::from_xyz(0.0, height * 0.55, z)
                        .with_scale(Vec3::new(width, 1.0, 1.0)),
                    Visibility::Hidden,
                ))
                .id()
        };
        let front_pair = light(
            &mut commands,
            &assets.paired_lights,
            &assets.front,
            length * 0.5 + 0.05,
        );
        let back_pair = light(
            &mut commands,
            &assets.paired_lights,
            &assets.back,
            -length * 0.5 - 0.05,
        );
        let front_single = light(
            &mut commands,
            &assets.single_light,
            &assets.front,
            length * 0.5 + 0.05,
        );
        let back_single = light(
            &mut commands,
            &assets.single_light,
            &assets.back,
            -length * 0.5 - 0.05,
        );
        let marker = commands
            .spawn((
                Mesh3d(assets.marker.clone()),
                MeshMaterial3d(assets.marker_colors[color].clone()),
                Transform::from_xyz(0.0, height, 0.0),
                Visibility::Hidden,
            ))
            .id();
        for child in [
            body,
            roof,
            front_pair,
            back_pair,
            front_single,
            back_single,
            marker,
        ] {
            commands.entity(root).add_child(child);
        }
        commands.entity(root).insert(Vehicle {
            edge: id,
            progress,
            hops: 0,
            width,
            pending_time: 0.0,
            visuals: [
                body,
                roof,
                front_pair,
                back_pair,
                front_single,
                back_single,
                marker,
            ],
        });
        band_counts[band] += 1;
        if in_view {
            visible_counts[band] += 1;
        }
        count += 1;
    }
    debug!(
        "Traffic graph: {} edges; {} vehicles ({} added), camera {camera_position:?}",
        graph.edges.len(),
        count,
        count - before,
    );
}

fn move_vehicles(
    mut commands: Commands,
    time: Res<Time>,
    graph: Res<TrafficGraph>,
    mut vehicles: Query<(Entity, &mut Vehicle, &mut Transform)>,
) {
    for (entity, mut vehicle, mut transform) in &mut vehicles {
        if !advance_vehicle(&mut vehicle, &graph, time.delta_secs()) {
            commands.entity(entity).despawn();
            continue;
        }
        if let Some(edge) = graph.edges.get(&vehicle.edge) {
            transform.translation = vehicle_position(edge, vehicle.progress);
            let direction = edge.end - edge.start;
            transform.rotation = Quat::from_rotation_y(direction.x.atan2(direction.z));
        }
    }
}

fn advance_vehicle(vehicle: &mut Vehicle, graph: &TrafficGraph, delta: f32) -> bool {
    let mut remaining = delta + vehicle.pending_time;
    for _ in 0..32 {
        let Some(edge) = graph.edges.get(&vehicle.edge) else {
            return false;
        };
        let length = edge.start.distance(edge.end);
        let seconds = (1.0 - vehicle.progress) * length / edge.speed;
        if remaining < seconds {
            vehicle.progress += remaining * edge.speed / length;
            remaining = 0.0;
            break;
        }
        remaining -= seconds;
        let Some(outgoing) = graph.outgoing.get(&edge.id.1) else {
            return false;
        };
        let reverse = EdgeId(edge.id.1, edge.id.0);
        let alternatives: Vec<_> = outgoing
            .iter()
            .copied()
            .filter(|id| *id != reverse)
            .collect();
        let choices = if alternatives.is_empty() {
            outgoing.as_slice()
        } else {
            alternatives.as_slice()
        };
        if choices.is_empty() {
            return false;
        }
        vehicle.hops += 1;
        vehicle.edge =
            choices[(edge_seed(vehicle.edge).wrapping_add(vehicle.hops) as usize) % choices.len()];
        vehicle.progress = 0.0;
    }
    vehicle.pending_time = remaining;
    true
}

#[allow(clippy::type_complexity)]
fn update_vehicle_visibility(
    override_lighting: Option<Res<TrafficLighting>>,
    sun: Query<(&DirectionalLight, &GlobalTransform)>,
    cameras: Query<(&Camera, &Projection, &GlobalTransform), With<Camera3d>>,
    vehicles: Query<(&Vehicle, &GlobalTransform)>,
    mut visibility: Query<&mut Visibility>,
    mut light_transforms: Query<&mut Transform, Without<Vehicle>>,
) {
    let lighting = override_lighting.as_deref().copied().unwrap_or_else(|| {
        let Some((light, transform)) = sun.iter().next() else {
            return TrafficLighting::Day;
        };
        traffic_lighting((transform.rotation() * Vec3::Z).y, light.illuminance)
    });
    let Some((camera, projection, camera_transform)) =
        cameras.iter().find(|(camera, _, _)| camera.is_active)
    else {
        return;
    };
    let Some(viewport) = camera.logical_viewport_size() else {
        return;
    };
    if viewport.y <= 0.0 {
        return;
    }
    for (vehicle, transform) in &vehicles {
        let in_range =
            traffic_band(camera_transform.translation(), transform.translation()).is_some();
        let depth = (transform.translation() - camera_transform.translation())
            .dot(camera_transform.rotation() * -Vec3::Z)
            .max(0.0);
        let world_per_pixel = match projection {
            Projection::Perspective(p) => 2.0 * depth * (p.fov * 0.5).tan() / viewport.y,
            Projection::Orthographic(p) => p.area.height() / viewport.y,
            Projection::Custom(_) => continue,
        };
        let paired = use_paired_lights(vehicle.width, world_per_pixel);
        let marker = vehicle.width < world_per_pixel * 2.0;
        let toward_camera = match projection {
            Projection::Orthographic(_) => camera_transform.rotation() * Vec3::Z,
            _ => camera_transform.translation() - transform.translation(),
        };
        let camera_side = toward_camera.dot(transform.rotation() * Vec3::Z);
        let desired = vehicle_visuals(lighting, paired, marker, camera_side, in_range);
        for (entity, show) in vehicle.visuals.into_iter().zip(desired) {
            if let Ok(mut value) = visibility.get_mut(entity) {
                let new = if show {
                    Visibility::Inherited
                } else {
                    Visibility::Hidden
                };
                if *value != new {
                    *value = new;
                }
            }
        }
        if in_range && !matches!(lighting, TrafficLighting::Day) && !paired {
            for entity in &vehicle.visuals[4..6] {
                if let Ok(mut light_transform) = light_transforms.get_mut(*entity) {
                    light_transform.scale.x = vehicle.width.max(world_per_pixel * 10.0);
                    light_transform.scale.y = (world_per_pixel * 16.67).max(1.0);
                    light_transform.rotation =
                        transform.rotation().inverse() * camera_transform.rotation();
                }
            }
        }
        if marker && let Ok(mut marker_transform) = light_transforms.get_mut(vehicle.visuals[6]) {
            marker_transform.scale = Vec3::splat(world_per_pixel * 3.0);
            marker_transform.rotation =
                transform.rotation().inverse() * camera_transform.rotation();
        }
    }
}

fn vehicle_visuals(
    lighting: TrafficLighting,
    paired: bool,
    marker: bool,
    camera_side: f32,
    in_range: bool,
) -> [bool; 7] {
    let geometry = in_range && !matches!(lighting, TrafficLighting::Night) && !marker;
    let lights = in_range && !matches!(lighting, TrafficLighting::Day);
    let front = lights && camera_side >= 0.0;
    let back = lights && camera_side <= 0.0;
    [
        geometry,
        geometry,
        front && paired,
        back && paired,
        front && !paired,
        back && !paired,
        in_range && !matches!(lighting, TrafficLighting::Night) && marker,
    ]
}

fn traffic_lighting(elevation: f32, illuminance: f32) -> TrafficLighting {
    if illuminance <= 0.0 || elevation < -0.104_528_46 {
        TrafficLighting::Night
    } else if elevation <= 0.0 {
        TrafficLighting::Twilight
    } else {
        TrafficLighting::Day
    }
}

fn use_paired_lights(width: f32, world_per_pixel: f32) -> bool {
    width * 0.72 >= world_per_pixel * 2.0
}

impl TrafficGraph {
    fn rebuild<'a>(&mut self, tiles: impl Iterator<Item = &'a TrafficTile>) {
        self.edges.clear();
        self.outgoing.clear();
        let tiles: Vec<_> = tiles.collect();
        let keys: std::collections::HashSet<_> =
            tiles.iter().map(|tile| (tile.z, tile.x, tile.y)).collect();
        let mut edges: Vec<_> = tiles
            .into_iter()
            .filter(|tile| {
                !(1..=tile.z)
                    .any(|shift| keys.contains(&(tile.z - shift, tile.x >> shift, tile.y >> shift)))
            })
            .flat_map(|tile| tile.edges.iter().copied())
            .collect();
        edges.sort_unstable_by_key(|edge| {
            let segment = segment_id(edge.id);
            (edge_seed(segment), segment, edge.id)
        });
        let mut last_segment = None;
        let mut segments = 0;
        for edge in edges {
            let segment = segment_id(edge.id);
            if last_segment != Some(segment) {
                if segments == MAX_SEGMENTS {
                    break;
                }
                segments += 1;
                last_segment = Some(segment);
            }
            self.edges.entry(edge.id).or_insert(edge);
        }
        for id in self.edges.keys() {
            self.outgoing.entry(id.0).or_default().push(*id);
        }
        for edges in self.outgoing.values_mut() {
            edges.sort_unstable();
        }
    }
}

// Clip buffered or overzoomed vector lines to the chunk that owns them.
pub(crate) fn clip_segment(start: Vec2, end: Vec2) -> Option<(Vec2, Vec2)> {
    let delta = end - start;
    let mut lower: f32 = 0.0;
    let mut upper: f32 = 1.0;
    for (p, q) in [
        (-delta.x, start.x + 0.5),
        (delta.x, 0.5 - start.x),
        (-delta.y, start.y + 0.5),
        (delta.y, 0.5 - start.y),
    ] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let t = q / p;
            if p < 0.0 {
                lower = lower.max(t);
            } else {
                upper = upper.min(t);
            }
            if lower > upper {
                return None;
            }
        }
    }
    let a = (start + lower * delta).clamp(Vec2::splat(-0.5), Vec2::splat(0.5));
    let b = (start + upper * delta).clamp(Vec2::splat(-0.5), Vec2::splat(0.5));
    (a.distance_squared(b) > 1e-12).then_some((a, b))
}

fn tile_edges(
    chunk: &Chunk,
    rect: Rect,
    heightmap: &Image,
    lines: &[TrafficLine],
    ground: &[crate::vector::GroundPolygon],
) -> Vec<Edge> {
    let overzoom = (chunk.z as u8).saturating_sub(MAX_VECTOR_TILE_ZOOM);
    let factor = 1 << overzoom;
    let offset = Vec2::new(
        chunk.x.rem_euclid(factor) as f32,
        chunk.y.rem_euclid(factor) as f32,
    );
    let remap =
        |point: Vec2| (point + Vec2::splat(0.5)) * factor as f32 - offset - Vec2::splat(0.5);
    let world = |point: Vec2, kind: TrafficKind| -> Option<Vec3> {
        let horizontal = rect.center() + point * rect.size();
        let height = get_elevation_for_chunk(Vec3::new(point.x, 0.0, point.y), heightmap, chunk)?;
        // Chunk transforms add one meter; road and water meshes add one and two more.
        let surface_offset = if kind == TrafficKind::Ferry { 3.0 } else { 2.0 };
        Some(Vec3::new(
            horizontal.x,
            height + surface_offset,
            horizontal.y,
        ))
    };
    let mut edges = Vec::new();
    for line in lines {
        for pair in line.points.windows(2) {
            let midpoint = (pair[0] + pair[1]) * 0.5;
            let airport = line.service
                && ground.iter().any(|area| {
                    area.layer == OMTLayer::Aeroway
                        && matches!(tag(&area.tags, "class"), Some("aerodrome" | "apron"))
                        && area
                            .polygon
                            .contains(&geo::Point::new(midpoint.x as f64, midpoint.y as f64))
                });
            if line.restricted && !airport {
                continue;
            }
            let Some((a, b)) = clip_segment(remap(pair[0]), remap(pair[1])) else {
                continue;
            };
            let (Some(start), Some(end)) = (world(a, line.kind), world(b, line.kind)) else {
                continue;
            };
            let from = Node::new(start, line.layer, line.kind);
            let to = Node::new(end, line.layer, line.kind);
            if from == to {
                continue;
            }
            let forward = Edge {
                id: EdgeId(from, to),
                start,
                end,
                speed: line.speed,
                airport,
            };
            let reverse = Edge {
                id: EdgeId(to, from),
                start: end,
                end: start,
                ..forward
            };
            match line.direction {
                Direction::Forward => edges.push(forward),
                Direction::Reverse => edges.push(reverse),
                Direction::Both => edges.extend([forward, reverse]),
            }
        }
    }
    edges
}

#[allow(clippy::type_complexity)]
fn collect_traffic_tiles(
    mut commands: Commands,
    chunks: Query<
        (Entity, &Chunk, &QuadTreeNodeComponent),
        (With<ChunkLoaded>, Without<TrafficTile>),
    >,
    assets: Res<Assets<MVTAsset>>,
    images: Res<Assets<Image>>,
) {
    for (entity, chunk, node) in &chunks {
        let (Some(tile), Some(heightmap)) =
            (assets.get(&chunk.vector), images.get(&chunk.elevation))
        else {
            continue;
        };
        commands.entity(entity).insert(TrafficTile {
            z: chunk.z,
            x: chunk.x,
            y: chunk.y,
            edges: tile_edges(
                chunk,
                node.rect,
                heightmap,
                &tile.tile.traffic_lines,
                &tile.tile.ground,
            ),
        });
    }
}

fn rebuild_traffic_graph(
    mut graph: ResMut<TrafficGraph>,
    tiles: Query<&TrafficTile>,
    added: Query<(), Added<TrafficTile>>,
    mut removed: RemovedComponents<TrafficTile>,
) {
    if !added.is_empty() || removed.read().next().is_some() {
        graph.rebuild(tiles.iter());
    }
}

fn parse_speed_kmh(value: &str) -> Option<f32> {
    let mut parts = value.split_whitespace();
    let value: f32 = parts.next()?.parse().ok()?;
    if !value.is_finite() || value <= 0.0 {
        return None;
    }
    match (parts.next(), parts.next()) {
        (None, None) | (Some("km/h" | "kmh" | "kph"), None) => Some(value),
        (Some("mph"), None) => Some(value * 1.609_344),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::{
        asset::{AssetApp, AssetMetaCheck, AssetPlugin, LoadState, RenderAssetUsages},
        camera::{CameraProjection, ComputedCameraValues, RenderTargetInfo},
        pbr::ExtendedMaterial,
        render::render_resource::{Extent3d, TextureDimension, TextureFormat},
        time::TimeUpdateStrategy,
    };
    use bevy_terrain::water::Water;
    use lyon::math::point;

    #[derive(Resource)]
    struct SceneFixture(Chunk);

    #[allow(clippy::too_many_arguments)]
    fn load_scene_fixture(
        mut commands: Commands,
        mut started: Local<bool>,
        fixture: Res<SceneFixture>,
        mut meshes: ResMut<Assets<Mesh>>,
        mut materials: ResMut<Assets<StandardMaterial>>,
        map_materials: Res<crate::material::MapMaterialHandle>,
        map_meshes: Res<crate::material::MapMeshHandle>,
        water: Res<crate::water::MapWaterMaterial>,
        images: Res<Assets<Image>>,
        tiles: Res<Assets<MVTAsset>>,
        config: Res<crate::config::OSMConfig>,
        server: Res<AssetServer>,
    ) {
        if *started || !server.is_loaded(fixture.0.vector.id()) {
            return;
        }
        *started = true;
        let rect = Rect::from_center_size(Vec2::ZERO, Vec2::splat(2_000.0));
        let entity = commands
            .spawn((
                fixture.0.clone(),
                bevy_terrain::mesh::rect_to_transform(rect),
                QuadTreeNodeComponent {
                    x: 0,
                    y: 0,
                    lod: 0,
                    rect,
                },
            ))
            .id();
        crate::load_data::load_chunk(
            &mut commands,
            &mut meshes,
            &mut materials,
            &map_materials,
            &map_meshes,
            &water,
            &images,
            &tiles,
            &config,
            entity,
            fixture.0.clone(),
        );
    }

    fn snapshot_hash(lines: &[String]) -> u64 {
        lines
            .iter()
            .flat_map(|line| line.bytes().chain([b'\n']))
            .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
            })
    }

    fn snapshot_meshes<T: Component>(world: &mut World) -> Vec<String> {
        let mut query = world.query_filtered::<(
            &Mesh3d,
            &MeshMaterial3d<StandardMaterial>,
            &Visibility,
            &GlobalTransform,
        ), With<T>>();
        let mut rows: Vec<_> = query
            .iter(world)
            .map(|(mesh, material, visibility, transform)| {
                let mesh = world
                    .resource::<Assets<Mesh>>()
                    .get(&mesh.0)
                    .expect("scene mesh");
                let positions = match mesh
                    .attribute(Mesh::ATTRIBUTE_POSITION)
                    .expect("mesh positions")
                {
                    bevy::mesh::VertexAttributeValues::Float32x3(positions) => positions,
                    _ => panic!("unexpected mesh positions"),
                };
                let color = world
                    .resource::<Assets<StandardMaterial>>()
                    .get(&material.0)
                    .expect("scene material")
                    .base_color
                    .to_linear();
                format!(
                    "{visibility:?}:{:.3},{:.3},{:.3},{:.3}:{}",
                    color.red,
                    color.green,
                    color.blue,
                    color.alpha,
                    positions
                        .iter()
                        .map(|position| {
                            let position = transform.transform_point(Vec3::from_array(*position));
                            format!("{:.2},{:.2},{:.2}", position.x, position.y, position.z)
                        })
                        .collect::<Vec<_>>()
                        .join(";")
                )
            })
            .collect();
        rows.sort();
        rows
    }

    fn snapshot_vehicle_visual(world: &World, entity: Entity) -> String {
        let mesh_handle = &world.get::<Mesh3d>(entity).expect("vehicle mesh").0;
        let material_handle = &world
            .get::<MeshMaterial3d<StandardMaterial>>(entity)
            .expect("vehicle material")
            .0;
        let mesh = world
            .resource::<Assets<Mesh>>()
            .get(mesh_handle)
            .expect("vehicle mesh asset");
        let material = world
            .resource::<Assets<StandardMaterial>>()
            .get(material_handle)
            .expect("vehicle material asset");
        let local = world
            .get::<Transform>(entity)
            .expect("vehicle visual transform");
        let visibility = world
            .get::<Visibility>(entity)
            .expect("vehicle visual visibility");
        let color = material.base_color.to_linear();
        let positions = match mesh
            .attribute(Mesh::ATTRIBUTE_POSITION)
            .expect("vehicle mesh positions")
        {
            bevy::mesh::VertexAttributeValues::Float32x3(positions) => positions,
            _ => panic!("unexpected vehicle mesh positions"),
        };
        let vertices = positions
            .iter()
            .map(|position| format!("{:.3},{:.3},{:.3}", position[0], position[1], position[2]))
            .collect::<Vec<_>>()
            .join(";");
        format!(
            "{visibility:?}:{:.2},{:.2},{:.2}:{:.2},{:.2},{:.2}:{:.3},{:.3},{:.3}:{:.2},{:.2},{:.2}:{vertices}",
            local.translation.x,
            local.translation.y,
            local.translation.z,
            local.scale.x,
            local.scale.y,
            local.scale.z,
            color.red,
            color.green,
            color.blue,
            material.emissive.red,
            material.emissive.green,
            material.emissive.blue,
        )
    }

    fn snapshot_vehicle_visuals(world: &mut World) -> Vec<String> {
        let mut query = world.query::<(&Vehicle, &Transform)>();
        let mut visuals: Vec<_> = query
            .iter(world)
            .map(|(vehicle, transform)| {
                let children = vehicle
                    .visuals
                    .iter()
                    .map(|entity| snapshot_vehicle_visual(world, *entity))
                    .collect::<Vec<_>>()
                    .join("|");
                format!(
                    "{:?}:{:.1}:{:.1}:{:.1}:{children}",
                    vehicle.edge.0.kind,
                    transform.translation.x,
                    transform.translation.y,
                    transform.translation.z
                )
            })
            .collect();
        visuals.sort();
        visuals
    }

    fn tags(values: &[(&str, &str)]) -> Vec<Tag> {
        values
            .iter()
            .map(|(key, val)| Tag {
                key: (*key).into(),
                val: (*val).into(),
            })
            .collect()
    }

    fn parse(values: &[(&str, &str)]) -> Option<TrafficLine> {
        traffic_line(
            &tags(values),
            &OMTLayer::Transportation,
            &[point(0.0, 0.0), point(0.1, 0.0)],
        )
    }

    #[test]
    fn parsed_scene_and_spawned_traffic_match_golden() {
        let fixture_path = "scene.pbf";
        let tile = crate::vector::parse_pbf(include_bytes!("../tests/fixtures/scene.pbf").to_vec())
            .expect("fixture must parse");
        assert!(
            !tile.traffic_lines.is_empty(),
            "fixture must contain traffic routes"
        );
        let heightmap = Image::new_fill(
            Extent3d {
                width: 512,
                height: 512,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            &[128, 0, 0, 255],
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::default(),
        );
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::transform::TransformPlugin,
            AssetPlugin {
                file_path: std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fixtures")
                    .to_string_lossy()
                    .into_owned(),
                meta_check: AssetMetaCheck::Never,
                ..default()
            },
        ))
        .init_asset::<Image>()
        .init_asset::<Mesh>()
        .init_asset::<StandardMaterial>()
        .init_asset::<ExtendedMaterial<StandardMaterial, Water>>()
        .init_asset::<MVTAsset>()
        .init_asset_loader::<crate::assets::mvt::MVTAssetLoader>()
        .init_resource::<crate::material::MapMaterialHandle>()
        .init_resource::<crate::material::MapMeshHandle>()
        .init_resource::<crate::water::MapWaterMaterial>()
        .init_resource::<crate::config::OSMConfig>()
        .insert_resource(TimeUpdateStrategy::ManualDuration(
            std::time::Duration::ZERO,
        ))
        .add_plugins(TrafficPlugin)
        .add_systems(
            Update,
            (load_scene_fixture, crate::load_data::handle_vector_tasks),
        );
        let elevation = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(heightmap);
        let vector = app.world().resource::<AssetServer>().load(fixture_path);
        let chunk = Chunk {
            x: 0,
            y: 0,
            z: 14,
            elevation_zoom: 12,
            elevation,
            raster: default(),
            vector,
        };
        let vector_id = chunk.vector.id();
        app.insert_resource(SceneFixture(chunk));
        app.world_mut().spawn((
            Camera3d::default(),
            Camera {
                computed: ComputedCameraValues {
                    clip_from_view: PerspectiveProjection::default().get_clip_from_view(),
                    target_info: Some(RenderTargetInfo {
                        physical_size: UVec2::new(1920, 1080),
                        scale_factor: 1.0,
                    }),
                    ..default()
                },
                ..default()
            },
            Transform::from_xyz(0.0, 100.0, 0.0).looking_at(Vec3::ZERO, Vec3::NEG_Z),
        ));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            app.update();
            let world = app.world_mut();
            if let Some(LoadState::Failed(error)) =
                world.resource::<AssetServer>().get_load_state(vector_id)
            {
                panic!("could not load fixture: {error}");
            }
            let mut tasks = world.query::<&crate::load_data::ComputeVectorTile>();
            let tasks_finished = tasks.iter(world).next().is_none();
            let mut strokes = world.query_filtered::<Entity, With<crate::load_data::OSMStroke>>();
            if tasks_finished
                && strokes.iter(world).next().is_some()
                && !world.resource::<TrafficGraph>().edges.is_empty()
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "fixture scene did not become ready"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let world = app.world_mut();
        let road_summary = snapshot_meshes::<crate::load_data::OSMStroke>(world);
        let road_meshes = road_summary.len();
        let road_hash = snapshot_hash(&road_summary);
        let building_summary = snapshot_meshes::<crate::load_data::OSMBuilding>(world);
        let building_meshes = building_summary.len();
        let building_hash = snapshot_hash(&building_summary);
        assert!(
            road_meshes > 0 && building_meshes > 0,
            "fixture must produce visible scene meshes"
        );
        let road_height = {
            let mut query = world
                .query_filtered::<(&Mesh3d, &GlobalTransform), With<crate::load_data::OSMStroke>>();
            let (mesh, transform) = query.iter(world).next().expect("road mesh");
            let mesh = world.resource::<Assets<Mesh>>().get(&mesh.0).unwrap();
            let Some(bevy::mesh::VertexAttributeValues::Float32x3(positions)) =
                mesh.attribute(Mesh::ATTRIBUTE_POSITION)
            else {
                panic!("unexpected road mesh positions");
            };
            transform.transform_point(Vec3::from_array(positions[0])).y
        };
        let graph = world.resource::<TrafficGraph>();
        assert!(!graph.edges.is_empty(), "fixture must generate route edges");
        for kind in [TrafficKind::Road, TrafficKind::Rail, TrafficKind::Ferry] {
            assert!(
                graph.edges.keys().any(|id| id.0.kind == kind),
                "missing {kind:?}"
            );
        }
        for edge in graph.edges.values() {
            let expected = road_height
                + if edge.id.0.kind == TrafficKind::Ferry {
                    1.0
                } else {
                    0.0
                };
            assert!((edge.start.y - expected).abs() < 0.01);
            assert!((edge.end.y - expected).abs() < 0.01);
        }
        assert!(
            graph.edges.values().any(|edge| edge.airport),
            "missing airport service route"
        );
        assert!(
            graph
                .edges
                .values()
                .any(|edge| edge.id.0.kind == TrafficKind::Road
                    && (edge.speed - 80.0 / 3.6).abs() < 0.001
                    && !graph.edges.contains_key(&EdgeId(edge.id.1, edge.id.0))),
            "fixture must preserve the one-way speed-limited road"
        );
        let mut edge_summary: Vec<_> = graph
            .edges
            .values()
            .map(|edge| {
                format!(
                    "{:?}:{}:{}:{}:{}:{}:{:.2}:{}",
                    edge.id.0.kind,
                    edge.id.0.x,
                    edge.id.0.z,
                    edge.id.1.x,
                    edge.id.1.z,
                    edge.id.0.layer,
                    edge.speed,
                    edge.airport
                )
            })
            .collect();
        edge_summary.sort();
        let edge_count = edge_summary.len();
        let edge_hash = snapshot_hash(&edge_summary);
        edge_summary.truncate(12);
        let visual_hash = snapshot_hash(&snapshot_vehicle_visuals(world));
        let mut query = world.query::<(&Vehicle, &Transform)>();
        let mut vehicles: Vec<_> = query
            .iter(world)
            .map(|(vehicle, transform)| {
                format!(
                    "{:?}:{:.1}:{:.1}:{:.1}",
                    vehicle.edge.0.kind,
                    transform.translation.x,
                    transform.translation.y,
                    transform.translation.z
                )
            })
            .collect();
        assert!(!vehicles.is_empty(), "fixture must spawn vehicles");
        vehicles.sort();
        let vehicle_count = vehicles.len();
        let vehicle_hash = snapshot_hash(&vehicles);
        vehicles.truncate(12);
        world.insert_resource(TrafficLighting::Night);
        app.update();
        let night_visual_hash = snapshot_hash(&snapshot_vehicle_visuals(app.world_mut()));
        assert_ne!(visual_hash, night_visual_hash, "night visuals must differ");
        let actual = format!(
            "fixture={fixture_path}\ntraffic_lines={}\nroad_meshes={road_meshes}\nroad_hash={road_hash:016x}\nbuilding_meshes={building_meshes}\nbuilding_hash={building_hash:016x}\nedges={edge_count}\nedge_hash={edge_hash:016x}\nvehicles={vehicle_count}\nvehicle_hash={vehicle_hash:016x}\nvisual_hash={visual_hash:016x}\nnight_visual_hash={night_visual_hash:016x}\nedge_sample:\n{}\nvehicle_sample:\n{}\n",
            tile.traffic_lines.len(),
            edge_summary.join("\n"),
            vehicles.join("\n")
        );
        assert_eq!(
            actual,
            include_str!("../tests/scene.golden"),
            "OSM scene golden mismatch"
        );
    }

    #[test]
    fn direction_defaults_to_both_and_respects_explicit_values() {
        assert_eq!(
            parse(&[("class", "minor")]).unwrap().direction,
            Direction::Both
        );
        assert_eq!(
            parse(&[("class", "minor"), ("oneway", "-1")])
                .unwrap()
                .direction,
            Direction::Reverse
        );
        assert_eq!(
            parse(&[("class", "minor"), ("junction", "roundabout")])
                .unwrap()
                .direction,
            Direction::Forward
        );
        assert_eq!(
            parse(&[
                ("class", "minor"),
                ("junction", "roundabout"),
                ("oneway", "no")
            ])
            .unwrap()
            .direction,
            Direction::Both
        );
    }

    #[test]
    fn speeds_follow_class_or_tag() {
        let motorway = parse(&[("class", "motorway")]).unwrap();
        let service = parse(&[("class", "service")]).unwrap();
        assert!(motorway.speed > service.speed);
        let limited = parse(&[("class", "minor"), ("maxspeed", "30 mph")]).unwrap();
        assert!((limited.speed - 13.4112).abs() < 0.001);
    }

    #[test]
    fn long_roads_have_multiple_spaced_vehicles() {
        let start = Vec3::ZERO;
        let end = Vec3::X * 120.0;
        let id = EdgeId(
            Node::new(start, 0, TrafficKind::Road),
            Node::new(end, 0, TrafficKind::Road),
        );
        let mut graph = TrafficGraph::default();
        graph.edges.insert(
            id,
            Edge {
                id,
                start,
                end,
                speed: 10.0,
                airport: false,
            },
        );
        let candidates =
            vehicle_candidates(&graph, Vec3::ZERO, None, &default(), [0; BAND_LIMITS.len()]);
        assert_eq!(candidates.len(), 6);
        let existing = HashMap::from([(id, vec![candidates[1].1])]);
        let remaining = vehicle_candidates(&graph, Vec3::ZERO, None, &existing, [1, 0, 0, 0, 0]);
        assert_eq!(remaining.len(), 5);
        assert!(
            remaining
                .iter()
                .all(|(_, progress)| *progress != candidates[1].1)
        );
    }

    #[test]
    fn newly_visible_roads_can_replace_offscreen_traffic_in_a_full_band() {
        let edge = |start: Vec3, end: Vec3| Edge {
            id: EdgeId(
                Node::new(start, 0, TrafficKind::Road),
                Node::new(end, 0, TrafficKind::Road),
            ),
            start,
            end,
            speed: 10.0,
            airport: false,
        };
        let behind = edge(Vec3::new(-50.0, 0.0, 100.0), Vec3::new(50.0, 0.0, 100.0));
        let ahead = edge(Vec3::new(-50.0, 0.0, -100.0), Vec3::new(50.0, 0.0, -100.0));
        let mut graph = TrafficGraph::default();
        graph.edges.insert(behind.id, behind);
        graph.edges.insert(ahead.id, ahead);
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<StandardMaterial>>()
            .insert_resource(graph)
            .add_systems(Startup, setup_vehicles)
            .add_systems(Update, spawn_vehicles);
        app.world_mut().spawn((
            Camera3d::default(),
            Camera {
                computed: ComputedCameraValues {
                    clip_from_view: PerspectiveProjection::default().get_clip_from_view(),
                    target_info: Some(RenderTargetInfo {
                        physical_size: UVec2::new(1920, 1080),
                        scale_factor: 1.0,
                    }),
                    ..default()
                },
                ..default()
            },
            GlobalTransform::IDENTITY,
        ));
        for _ in 0..BAND_LIMITS[0].1 {
            app.world_mut().spawn((
                Vehicle {
                    edge: behind.id,
                    progress: 0.5,
                    hops: 0,
                    width: 1.8,
                    pending_time: 0.0,
                    visuals: [Entity::PLACEHOLDER; 7],
                },
                GlobalTransform::from_translation(Vec3::new(0.0, 0.0, 100.0)),
            ));
        }
        app.update();
        let world = app.world_mut();
        let mut vehicles = world.query::<&Vehicle>();
        assert_eq!(vehicles.iter(world).count(), BAND_LIMITS[0].1);
        assert!(vehicles.iter(world).any(|vehicle| vehicle.edge == ahead.id));
    }

    #[test]
    fn opposite_road_directions_use_different_sides() {
        let start = Vec3::ZERO;
        let end = Vec3::Z * 100.0;
        let a = Node::new(start, 0, TrafficKind::Road);
        let b = Node::new(end, 0, TrafficKind::Road);
        let forward = Edge {
            id: EdgeId(a, b),
            start,
            end,
            speed: 10.0,
            airport: false,
        };
        let reverse = Edge {
            id: EdgeId(b, a),
            start: end,
            end: start,
            ..forward
        };
        let forward_position = vehicle_position(&forward, 0.5);
        let reverse_position = vehicle_position(&reverse, 0.5);
        assert!(forward_position.x > 0.0);
        assert!(reverse_position.x < 0.0);
        assert!((forward_position.z - reverse_position.z).abs() < 0.001);
    }

    #[test]
    fn opposite_trains_do_not_start_at_the_same_position() {
        let start = Vec3::ZERO;
        let end = Vec3::Z * 300.0;
        let a = Node::new(start, 0, TrafficKind::Rail);
        let b = Node::new(end, 0, TrafficKind::Rail);
        let forward = Edge {
            id: EdgeId(a, b),
            start,
            end,
            speed: 10.0,
            airport: false,
        };
        let reverse = Edge {
            id: EdgeId(b, a),
            start: end,
            end: start,
            ..forward
        };
        let mut graph = TrafficGraph::default();
        graph.edges.insert(forward.id, forward);
        graph.edges.insert(reverse.id, reverse);
        let candidates =
            vehicle_candidates(&graph, Vec3::ZERO, None, &default(), [0; BAND_LIMITS.len()]);
        assert_eq!(candidates.len(), 2);
        let positions: Vec<_> = candidates
            .iter()
            .map(|(id, progress)| vehicle_position(&graph.edges[id], *progress))
            .collect();
        assert!(positions[0].distance(positions[1]) > 20.0);
    }

    #[test]
    fn long_edge_intersecting_range_is_not_excluded_by_its_midpoint() {
        let start = Vec3::X * 14_000.0;
        let end = Vec3::X * 30_000.0;
        let id = EdgeId(
            Node::new(start, 0, TrafficKind::Road),
            Node::new(end, 0, TrafficKind::Road),
        );
        let mut graph = TrafficGraph::default();
        graph.edges.insert(
            id,
            Edge {
                id,
                start,
                end,
                speed: 10.0,
                airport: false,
            },
        );
        let candidates =
            vehicle_candidates(&graph, Vec3::ZERO, None, &default(), [0; BAND_LIMITS.len()]);
        assert!(candidates.iter().any(|(candidate, _)| *candidate == id));
        assert!(
            candidates
                .iter()
                .all(|(_, progress)| start.lerp(end, *progress).length() <= TRAFFIC_RANGE)
        );
    }

    #[test]
    fn only_supported_accessible_transport_routes_are_used() {
        assert!(parse(&[("class", "ferry")]).is_some());
        assert!(parse(&[("class", "path")]).is_none());
        assert!(parse(&[("class", "minor_construction")]).is_none());
        assert!(parse(&[("class", "minor"), ("tunnel", "yes")]).is_none());
        assert!(parse(&[("class", "minor"), ("access", "no")]).is_none());
        assert!(parse(&[("class", "minor"), ("motor_vehicle", "no")]).is_none());
        assert!(parse(&[("class", "ferry"), ("motor_vehicle", "no")]).is_some());
        assert!(parse(&[("class", "rail"), ("motor_vehicle", "no")]).is_some());
    }

    #[test]
    fn clips_segments_to_the_owning_tile() {
        let (a, b) = clip_segment(Vec2::new(-1.0, 0.0), Vec2::new(1.0, 0.0)).unwrap();
        assert_eq!(a, Vec2::new(-0.5, 0.0));
        assert_eq!(b, Vec2::new(0.5, 0.0));
        assert!(clip_segment(Vec2::new(1.0, 1.0), Vec2::new(2.0, 2.0)).is_none());
    }

    #[test]
    fn traffic_range_is_measured_from_the_camera_in_three_dimensions() {
        let camera = Vec3::new(100.0, 1000.0, 0.0);
        assert_eq!(traffic_band(camera, camera + Vec3::X * 14_999.0), Some(4));
        assert_eq!(traffic_band(camera, camera + Vec3::X * 15_000.0), Some(4));
        assert_eq!(traffic_band(camera, camera + Vec3::X * 15_001.0), None);
        assert_eq!(traffic_band(camera, camera + Vec3::Y * 15_001.0), None);
        assert_eq!(
            BAND_LIMITS.iter().map(|(_, limit)| limit).sum::<usize>(),
            MAX_VEHICLES
        );
    }

    #[test]
    fn distant_edges_receive_vehicle_slots_even_when_nearby_roads_are_busy() {
        let mut graph = TrafficGraph::default();
        let mut distant = None;
        let mut outside = None;
        for i in 0..300 {
            let center = Vec3::new(i as f32, 0.0, 0.0);
            let start = center - Vec3::Z * 40.0;
            let end = center + Vec3::Z * 40.0;
            let id = EdgeId(
                Node::new(start, 0, TrafficKind::Road),
                Node::new(end, 0, TrafficKind::Road),
            );
            graph.edges.insert(
                id,
                Edge {
                    id,
                    start,
                    end,
                    speed: 10.0,
                    airport: false,
                },
            );
        }
        for distance in [14_998.0, 15_002.0] {
            let start = Vec3::new(distance, 0.0, -40.0);
            let end = Vec3::new(distance, 0.0, 40.0);
            let id = EdgeId(
                Node::new(start, 0, TrafficKind::Road),
                Node::new(end, 0, TrafficKind::Road),
            );
            graph.edges.insert(
                id,
                Edge {
                    id,
                    start,
                    end,
                    speed: 10.0,
                    airport: false,
                },
            );
            if distance < TRAFFIC_RANGE {
                distant = Some(id);
            } else {
                outside = Some(id);
            }
        }
        let candidates =
            vehicle_candidates(&graph, Vec3::ZERO, None, &default(), [0; BAND_LIMITS.len()]);
        assert!(candidates.iter().any(|(id, _)| *id == distant.unwrap()));
        assert!(!candidates.iter().any(|(id, _)| *id == outside.unwrap()));
        assert!(
            candidates
                .iter()
                .filter(|(id, progress)| {
                    traffic_band(Vec3::ZERO, vehicle_position(&graph.edges[id], *progress))
                        == Some(0)
                })
                .count()
                <= BAND_LIMITS[0].1
        );
    }

    #[test]
    fn graph_preserves_direction_and_separates_layers_and_modes() {
        let a = Node::new(Vec3::ZERO, 0, TrafficKind::Road);
        let b = Node::new(Vec3::X * 10.0, 0, TrafficKind::Road);
        let elevated = Node::new(Vec3::X * 10.0, 1, TrafficKind::Road);
        let rail = Node::new(Vec3::X * 10.0, 0, TrafficKind::Rail);
        let edge = Edge {
            id: EdgeId(a, b),
            start: Vec3::ZERO,
            end: Vec3::X * 10.0,
            speed: 10.0,
            airport: false,
        };
        let tile = TrafficTile {
            edges: vec![edge, edge],
            ..default()
        };
        let mut graph = TrafficGraph::default();
        graph.rebuild(std::iter::once(&tile));
        assert_eq!(graph.edges.len(), 1);
        assert_eq!(graph.outgoing[&a], vec![EdgeId(a, b)]);
        assert!(!graph.outgoing.contains_key(&b));
        assert_ne!(b, elevated);
        assert_ne!(b, rail);
        graph.rebuild(std::iter::empty());
        assert!(graph.edges.is_empty());
        assert!(graph.outgoing.is_empty());
    }

    #[test]
    fn graph_limit_keeps_both_directions_of_a_segment() {
        let mut edges = Vec::new();
        for i in 0..=MAX_SEGMENTS {
            let start = Vec3::new(i as f32 * 10.0, 0.0, 0.0);
            let end = start + Vec3::Z * 10.0;
            let a = Node::new(start, 0, TrafficKind::Road);
            let b = Node::new(end, 0, TrafficKind::Road);
            edges.push(Edge {
                id: EdgeId(a, b),
                start,
                end,
                speed: 10.0,
                airport: false,
            });
            edges.push(Edge {
                id: EdgeId(b, a),
                start: end,
                end: start,
                speed: 10.0,
                airport: false,
            });
        }
        let tile = TrafficTile { edges, ..default() };
        let mut graph = TrafficGraph::default();
        graph.rebuild(std::iter::once(&tile));
        assert_eq!(graph.edges.len(), MAX_SEGMENTS * 2);
        for id in graph.edges.keys() {
            assert!(graph.edges.contains_key(&EdgeId(id.1, id.0)));
        }
    }

    #[test]
    fn lighting_follows_solar_elevation_and_projected_separation() {
        assert!(matches!(traffic_lighting(0.01, 1.0), TrafficLighting::Day));
        assert!(matches!(
            traffic_lighting(-0.05, 1.0),
            TrafficLighting::Twilight
        ));
        assert!(matches!(
            traffic_lighting(-0.11, 1.0),
            TrafficLighting::Night
        ));
        assert!(matches!(traffic_lighting(0.1, 0.0), TrafficLighting::Night));
        assert!(use_paired_lights(2.0, 0.5));
        assert!(!use_paired_lights(2.0, 1.0));
        assert!(use_paired_lights(8.0, 1.0));
    }

    #[test]
    fn distant_day_markers_and_night_lights_respect_the_range() {
        assert_eq!(
            vehicle_visuals(TrafficLighting::Day, false, true, 1.0, true),
            [false, false, false, false, false, false, true]
        );
        assert_eq!(
            vehicle_visuals(TrafficLighting::Night, false, true, -1.0, true),
            [false, false, false, false, false, true, false]
        );
        for lighting in [TrafficLighting::Day, TrafficLighting::Night] {
            assert_eq!(
                vehicle_visuals(lighting, false, true, 1.0, false),
                [false; 7]
            );
        }
    }

    #[test]
    fn movement_follows_directed_edges_and_speed() {
        let a = Node::new(Vec3::ZERO, 0, TrafficKind::Road);
        let b = Node::new(Vec3::X * 100.0, 0, TrafficKind::Road);
        let c = Node::new(Vec3::X * 200.0, 0, TrafficKind::Road);
        let first = Edge {
            id: EdgeId(a, b),
            start: Vec3::ZERO,
            end: Vec3::X * 100.0,
            speed: 10.0,
            airport: false,
        };
        let second = Edge {
            id: EdgeId(b, c),
            start: Vec3::X * 100.0,
            end: Vec3::X * 200.0,
            speed: 20.0,
            airport: false,
        };
        let tile = TrafficTile {
            edges: vec![first, second],
            ..default()
        };
        let mut graph = TrafficGraph::default();
        graph.rebuild(std::iter::once(&tile));
        let mut vehicle = Vehicle {
            edge: first.id,
            progress: 0.0,
            hops: 0,
            width: 2.0,
            pending_time: 0.0,
            visuals: [Entity::PLACEHOLDER; 7],
        };
        assert!(advance_vehicle(&mut vehicle, &graph, 12.0));
        assert_eq!(vehicle.edge, second.id);
        assert!((vehicle.progress - 0.4).abs() < 0.0001);
        assert!(!advance_vehicle(&mut vehicle, &graph, 4.0));
    }

    #[test]
    fn parent_and_child_tiles_do_not_duplicate_traffic() {
        let a = Node::new(Vec3::ZERO, 0, TrafficKind::Road);
        let b = Node::new(Vec3::X * 100.0, 0, TrafficKind::Road);
        let c = Node::new(Vec3::X * 50.0, 0, TrafficKind::Road);
        let parent = TrafficTile {
            z: 1,
            x: 1,
            y: 1,
            edges: vec![Edge {
                id: EdgeId(a, b),
                start: Vec3::ZERO,
                end: Vec3::X * 100.0,
                speed: 10.0,
                airport: false,
            }],
        };
        let child = TrafficTile {
            z: 2,
            x: 2,
            y: 2,
            edges: vec![Edge {
                id: EdgeId(a, c),
                start: Vec3::ZERO,
                end: Vec3::X * 50.0,
                speed: 10.0,
                airport: false,
            }],
        };
        let mut graph = TrafficGraph::default();
        graph.rebuild([&parent, &child].into_iter());
        assert!(graph.edges.contains_key(&EdgeId(a, b)));
        assert!(!graph.edges.contains_key(&EdgeId(a, c)));
        graph.rebuild([&child].into_iter());
        assert!(graph.edges.contains_key(&EdgeId(a, c)));
    }
}
