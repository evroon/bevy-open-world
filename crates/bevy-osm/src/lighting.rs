use std::collections::HashMap;

use bevy::{
    mesh::{Indices, PrimitiveTopology},
    prelude::*,
};
use lyon::math::Point;

use crate::{
    chunk::Chunk, load_data::get_elevation_for_chunk, mesh::LightColor, schema::layer::OMTLayer,
    tag::Tag, vector::PolygonInstruction,
};

#[derive(Default)]
struct LightMesh {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    indices: Vec<u32>,
}

#[derive(Component)]
pub(crate) struct LightDiscVertices(pub Vec<[f32; 3]>);

/// Keep light discs within a useful screen-space size in the current view.
#[expect(clippy::type_complexity)]
pub(crate) fn update_light_disc_sizes(
    camera: Query<(&Camera, &Projection, &GlobalTransform), With<Camera3d>>,
    lights: Query<(
        &Mesh3d,
        Ref<GlobalTransform>,
        Ref<LightDiscVertices>,
        Ref<Visibility>,
    )>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut previous_view: Local<Option<(Vec3, Quat, f32, f32)>>,
) {
    let Some((camera, projection, camera_transform)) = camera.iter().find(|(c, _, _)| c.is_active)
    else {
        return;
    };
    let Some(viewport) = camera.logical_viewport_size() else {
        return;
    };
    let camera_position = camera_transform.translation();
    let camera_rotation = camera_transform.rotation();
    let forward = camera_rotation * -Vec3::Z;
    let right = camera_rotation * Vec3::X;
    let up = camera_rotation * Vec3::Y;

    if viewport.y <= 0.0 {
        return;
    }
    let view_scale = match projection {
        Projection::Perspective(p) => -p.fov,
        Projection::Orthographic(p) => p.area.height(),
        Projection::Custom(_) => return,
    };
    let view = (camera_position, camera_rotation, viewport.y, view_scale);
    let camera_changed = previous_view.as_ref() != Some(&view);
    *previous_view = Some(view);
    for (mesh_handle, transform, originals, visibility) in &lights {
        if *visibility == Visibility::Hidden {
            continue;
        }
        if !camera_changed
            && !transform.is_changed()
            && !originals.is_added()
            && !visibility.is_changed()
        {
            continue;
        }
        let Some(mut mesh) = meshes.get_mut(&mesh_handle.0) else {
            continue;
        };
        let Some(bevy::mesh::VertexAttributeValues::Float32x3(positions)) =
            mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION)
        else {
            continue;
        };
        let world_from_local = transform.affine();
        let local_from_world = world_from_local.inverse();
        let (original_discs, _) = originals.0.as_chunks::<9>();
        let (discs, _) = positions.as_chunks_mut::<9>();
        for (original, vertices) in original_discs.iter().zip(discs) {
            let center = Vec3::from_array(original[0]);
            let world_center = world_from_local.transform_point3(center);
            let original_radius = world_from_local
                .transform_vector3(Vec3::from_array(original[1]) - center)
                .length();
            let depth = (world_center - camera_position).dot(forward).max(0.0);
            let Some(radius) = light_disc_radius(projection, viewport.y, depth, original_radius)
            else {
                continue;
            };
            vertices[0] = center.to_array();
            for (i, vertex) in vertices[1..].iter_mut().enumerate() {
                let angle = i as f32 * std::f32::consts::TAU / 8.0;
                let offset = (right * angle.cos() + up * angle.sin()) * radius;
                *vertex = (center + local_from_world.transform_vector3(offset)).to_array();
            }
        }
    }
}

fn light_disc_radius(
    projection: &Projection,
    viewport_height: f32,
    depth: f32,
    original_radius: f32,
) -> Option<f32> {
    let world_per_pixel = match projection {
        Projection::Perspective(p) => 2.0 * depth * (p.fov * 0.5).tan() / viewport_height,
        Projection::Orthographic(p) => p.area.height() / viewport_height,
        Projection::Custom(_) => return None,
    };
    Some(original_radius.clamp(world_per_pixel * 0.75, world_per_pixel * 2.0))
}

impl LightMesh {
    fn quad(&mut self, corners: [Vec3; 4], normal: Vec3) {
        let start = self.positions.len() as u32;
        self.positions
            .extend(corners.map(|corner| corner.to_array()));
        self.normals.extend([normal.to_array(); 4]);
        self.indices
            .extend([start, start + 1, start + 2, start, start + 2, start + 3]);
    }

    fn disc(&mut self, center: Vec3, x: Vec3, z: Vec3) {
        let start = self.positions.len() as u32;
        self.positions.push(center.to_array());
        self.normals.push(Vec3::Y.to_array());
        for i in 0..8 {
            let angle = i as f32 * std::f32::consts::TAU / 8.0;
            self.positions
                .push((center + x * angle.cos() - z * angle.sin()).to_array());
            self.normals.push(Vec3::Y.to_array());
        }
        for i in 0..8 {
            self.indices
                .extend([start, start + 1 + i, start + 1 + (i + 1) % 8]);
        }
    }

    fn into_mesh(self) -> Mesh {
        let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, Default::default());
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, self.positions);
        mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, self.normals);
        mesh.insert_indices(Indices::U32(self.indices));
        mesh
    }
}

#[derive(Default)]
pub(crate) struct LightMeshes {
    surfaces: HashMap<LightColor, LightMesh>,
    windows: LightMesh,
    floods: Vec<Vec3>,
}

impl LightMeshes {
    pub(crate) fn settlement(&mut self, point: Vec2, rank: u8, chunk: &Chunk, heightmap: &Image) {
        let Some(height) =
            get_elevation_for_chunk(Vec3::new(point.x, 0.0, point.y), heightmap, chunk)
        else {
            return;
        };
        let radius_m = 15_000.0 / f32::from(rank.max(1)).sqrt();
        let radius = Vec2::splat(radius_m) / chunk.get_size_in_meters();
        self.surfaces
            .entry(LightColor::Settlement)
            .or_default()
            .disc(
                Vec3::new(point.x, height + 2_500.0, point.y),
                Vec3::X * radius.x,
                Vec3::Z * radius.y,
            );
    }

    fn ground_light(&mut self, color: LightColor, point: Vec2, chunk: &Chunk, heightmap: &Image) {
        self.add_ground_light(color, point, point, 1.5, chunk, heightmap);
    }

    fn add_ground_light(
        &mut self,
        color: LightColor,
        point: Vec2,
        elevation_point: Vec2,
        altitude: f32,
        chunk: &Chunk,
        heightmap: &Image,
    ) {
        let Some(height) = get_elevation_for_chunk(
            Vec3::new(elevation_point.x, 0.0, elevation_point.y),
            heightmap,
            chunk,
        ) else {
            return;
        };
        let size = chunk.get_size_in_meters();
        let radius_m = match color {
            LightColor::RunwayCenter
            | LightColor::RunwayEdge
            | LightColor::TaxiwayCenter
            | LightColor::TaxiwayEdge
            | LightColor::Threshold
            | LightColor::Approach
            | LightColor::ApproachRed => 2.0,
            LightColor::Apron => 2.5,
            _ => 2.5,
        };
        let radius = Vec2::splat(radius_m) / size;
        let y = height + altitude;
        let center = Vec3::new(point.x, y, point.y);
        let x = Vec3::X * radius.x;
        let z = Vec3::Z * radius.y;
        self.surfaces.entry(color).or_default().disc(center, x, z);
    }

    pub(crate) fn path(
        &mut self,
        tags: &[Tag],
        layer: &OMTLayer,
        points: &[Point],
        chunk: &Chunk,
        heightmap: &Image,
    ) {
        if !is_surface_lit(tags) {
            return;
        }
        let Some(class) = tags
            .iter()
            .find(|tag| tag.key == "class")
            .map(|tag| tag.val.as_str())
        else {
            return;
        };
        let size = chunk.get_size_in_meters();
        let (spacing, offset, color, airport) = match (layer, class) {
            (OMTLayer::Transportation, "motorway" | "trunk") => {
                (45.0, 9.0, LightColor::Motorway, false)
            }
            (OMTLayer::Transportation, "primary" | "secondary") => {
                (35.0, 6.0, LightColor::Arterial, false)
            }
            (
                OMTLayer::Transportation,
                "tertiary" | "minor" | "service" | "busway" | "bus_guideway",
            ) => (30.0, 4.0, LightColor::Local, false),
            (OMTLayer::Transportation, "rail") => (45.0, 4.0, LightColor::Rail, false),
            (OMTLayer::Aeroway, "runway") => (15.24, 0.0, LightColor::RunwayCenter, true),
            (OMTLayer::Aeroway, "taxiway") => (30.0, 0.0, LightColor::TaxiwayCenter, true),
            (OMTLayer::Aeroway, "jetway" | "jet_bridge") => (15.0, 0.0, LightColor::Jetway, true),
            _ => return,
        };
        let path = if airport {
            airport_centerline(points, size)
        } else {
            points.iter().map(|p| Vec2::new(p.x, p.y)).collect()
        };
        sample_path(&path, size, spacing, |point, normal| {
            if offset == 0.0 {
                self.ground_light(color.clone(), point, chunk, heightmap);
            } else {
                self.ground_light(
                    color.clone(),
                    point + normal * offset / size,
                    chunk,
                    heightmap,
                );
                self.ground_light(
                    color.clone(),
                    point - normal * offset / size,
                    chunk,
                    heightmap,
                );
            }
        });
        if class == "runway" || class == "taxiway" {
            let (edge_spacing, half_width, edge_color) = if class == "runway" {
                (60.0, 22.5, LightColor::RunwayEdge)
            } else {
                (30.0, 11.0, LightColor::TaxiwayEdge)
            };
            sample_path(&path, size, edge_spacing, |point, normal| {
                self.ground_light(
                    edge_color.clone(),
                    point + normal * half_width / size,
                    chunk,
                    heightmap,
                );
                self.ground_light(
                    edge_color.clone(),
                    point - normal * half_width / size,
                    chunk,
                    heightmap,
                );
            });
        }
        if class == "runway" && path.len() >= 2 {
            for (end, next) in [
                (path[0], path[1]),
                (path[path.len() - 1], path[path.len() - 2]),
            ] {
                // Only the child containing a genuine source-tile endpoint owns its approach.
                if end.abs().max_element() >= 0.5
                    || source_tile_position(end, chunk).abs().max_element() >= 0.48
                {
                    continue;
                }
                let direction = ((end - next) * size).normalize_or_zero();
                if direction == Vec2::ZERO {
                    continue;
                }
                let perpendicular = Vec2::new(-direction.y, direction.x);
                for across in -7..=7 {
                    let point = end + perpendicular * (across as f32 * 3.0) / size;
                    self.approach_light(LightColor::Threshold, point, chunk, heightmap);
                }
                for step in 1..=30 {
                    let point = end + direction * (step as f32 * 30.0) / size;
                    for offset in [-3.0, 0.0, 3.0] {
                        self.approach_light(
                            LightColor::Approach,
                            point + perpendicular * offset / size,
                            chunk,
                            heightmap,
                        );
                    }
                    if step <= 10 {
                        for offset in [-18.0, -15.0, 15.0, 18.0] {
                            self.approach_light(
                                LightColor::ApproachRed,
                                point + perpendicular * offset / size,
                                chunk,
                                heightmap,
                            );
                        }
                    }
                    if matches!(step, 5 | 10 | 15) {
                        for across in -10..=10 {
                            self.approach_light(
                                LightColor::Approach,
                                point + perpendicular * (across as f32 * 3.0) / size,
                                chunk,
                                heightmap,
                            );
                        }
                    }
                }
                for step in 1..=9 {
                    let point = end - direction * (step as f32 * 30.0) / size;
                    for offset in [-12.0, -9.0, -6.0, 6.0, 9.0, 12.0] {
                        self.approach_light(
                            LightColor::RunwayCenter,
                            point + perpendicular * offset / size,
                            chunk,
                            heightmap,
                        );
                    }
                    for (index, color) in [
                        LightColor::Approach,
                        LightColor::Approach,
                        LightColor::ApproachRed,
                        LightColor::ApproachRed,
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let point = end - direction * 250.0 / size
                            + perpendicular * (38.0 + index as f32 * 8.0) / size;
                        self.approach_light(color, point, chunk, heightmap);
                    }
                }
            }
        }
    }

    fn approach_light(&mut self, color: LightColor, point: Vec2, chunk: &Chunk, heightmap: &Image) {
        self.add_ground_light(
            color,
            point,
            point.clamp(Vec2::splat(-0.499), Vec2::splat(0.499)),
            1.5,
            chunk,
            heightmap,
        );
    }

    pub(crate) fn apron(
        &mut self,
        tags: &[Tag],
        points: &[Point],
        chunk: &Chunk,
        heightmap: &Image,
    ) {
        if !is_surface_lit(tags) || points.len() < 4 || points.first() != points.last() {
            return;
        }
        let size = chunk.get_size_in_meters();
        let min = points
            .iter()
            .fold(Vec2::splat(0.5), |v, p| v.min(Vec2::new(p.x, p.y)))
            .max(Vec2::splat(-0.5));
        let max = points
            .iter()
            .fold(Vec2::splat(-0.5), |v, p| v.max(Vec2::new(p.x, p.y)))
            .min(Vec2::splat(0.5));
        let start = ((min + 0.5) * size / 160.0).ceil().as_ivec2();
        let end = ((max + 0.5) * size / 160.0).floor().as_ivec2();
        for x in start.x..=end.x {
            for y in start.y..=end.y {
                let point = Vec2::new(x as f32, y as f32) * 160.0 / size - 0.5;
                if point.abs().max_element() >= 0.5 || !inside_polygon(point, points) {
                    continue;
                }
                let Some(height) =
                    get_elevation_for_chunk(Vec3::new(point.x, 0.0, point.y), heightmap, chunk)
                else {
                    continue;
                };
                self.add_ground_light(LightColor::Apron, point, point, 20.0, chunk, heightmap);
                self.floods.push(Vec3::new(point.x, height + 20.0, point.y));
            }
        }
    }

    pub(crate) fn building(&mut self, points: &[Point], height: f32, base: f32, chunk: &Chunk) {
        let size = chunk.get_size_in_meters();
        let area: f32 = points
            .windows(2)
            .map(|pair| pair[0].x * pair[1].y - pair[1].x * pair[0].y)
            .sum();
        for pair in points.windows(2) {
            let start = Vec2::new(pair[0].x, pair[0].y);
            let end = Vec2::new(pair[1].x, pair[1].y);
            let delta = (end - start) * size;
            let length = delta.length();
            if length < 4.0 {
                continue;
            }
            let tangent = delta / length;
            let normal = Vec2::new(tangent.y, -tangent.x) * area.signum();
            let columns = (length / 5.0).floor() as usize;
            let floors = (height / 4.0).floor().min(30.0) as usize;
            for column in 0..columns {
                let along = (column as f32 + 0.5) * length / columns as f32;
                let center = start + (tangent * along + normal * 0.12) / size;
                for floor in 0..floors {
                    if (column * 13 + floor * 7) % 4 == 0 {
                        continue;
                    }
                    let y = base + 2.0 + floor as f32 * 4.0;
                    let half = tangent * 0.9 / size;
                    let p = Vec3::new(center.x, y, center.y);
                    let h = Vec3::new(half.x, 0.0, half.y);
                    let up = Vec3::Y * 0.7;
                    self.windows.quad(
                        [p - h - up, p + h - up, p + h + up, p - h + up],
                        Vec3::new(normal.x, 0.0, normal.y),
                    );
                }
            }
        }
    }

    pub(crate) fn into_meshes(self) -> (Vec<(LightColor, Mesh)>, Option<Mesh>, Vec<Vec3>) {
        let windows = (!self.windows.positions.is_empty()).then(|| self.windows.into_mesh());
        let surfaces = self
            .surfaces
            .into_iter()
            .map(|(color, mesh)| (color, mesh.into_mesh()))
            .collect();
        (surfaces, windows, self.floods)
    }
}

fn inside_polygon(point: Vec2, points: &[Point]) -> bool {
    points.windows(2).fold(false, |inside, edge| {
        let a = Vec2::new(edge[0].x, edge[0].y);
        let b = Vec2::new(edge[1].x, edge[1].y);
        if (a.y > point.y) != (b.y > point.y)
            && point.x < (b.x - a.x) * (point.y - a.y) / (b.y - a.y) + a.x
        {
            !inside
        } else {
            inside
        }
    })
}

fn source_tile_position(point: Vec2, chunk: &Chunk) -> Vec2 {
    let overzoom = (chunk.z as u8).saturating_sub(crate::cache::MAX_VECTOR_TILE_ZOOM);
    let factor = 1 << overzoom;
    let index = Vec2::new(
        chunk.x.rem_euclid(factor) as f32,
        chunk.y.rem_euclid(factor) as f32,
    );
    (point + 0.5 + index) / factor as f32 - 0.5
}

pub(crate) fn redundant_airport_polygon(
    tags: &[Tag],
    layer: &OMTLayer,
    points: &[Point],
    features: &[PolygonInstruction],
    size: Vec2,
) -> bool {
    if *layer != OMTLayer::Aeroway || points.len() < 4 || points.first() != points.last() {
        return false;
    }
    let Some(class) = tags
        .iter()
        .find(|tag| tag.key == "class")
        .map(|tag| tag.val.as_str())
    else {
        return false;
    };
    if !matches!(class, "runway" | "taxiway") {
        return false;
    }
    if points
        .iter()
        .any(|point| point.x.abs().max(point.y.abs()) >= 0.48)
    {
        return true;
    }
    let axis = airport_centerline(points, size);
    if axis.len() < 2 {
        return true;
    }
    let center = (axis[0] + axis[1]) * 0.5 * size;
    let direction = ((axis[1] - axis[0]) * size).normalize_or_zero();
    features.iter().any(|(other_tags, other_layer, other)| {
        if *other_layer != OMTLayer::Aeroway
            || other.len() < 2
            || other.first() == other.last()
            || !other_tags
                .iter()
                .any(|tag| tag.key == "class" && tag.val == class)
        {
            return false;
        }
        other.windows(2).any(|segment| {
            let a = Vec2::new(segment[0].x, segment[0].y) * size;
            let b = Vec2::new(segment[1].x, segment[1].y) * size;
            let d = b - a;
            let length_sq = d.length_squared();
            if length_sq <= f32::EPSILON || direction.dot(d.normalize()).abs() < 0.95 {
                return false;
            }
            let t = ((center - a).dot(d) / length_sq).clamp(0.0, 1.0);
            (center - (a + d * t)).length() < 35.0
        })
    })
}

fn is_surface_lit(tags: &[Tag]) -> bool {
    !tags.iter().any(|tag| match tag.key.as_str() {
        "lit" => tag.val == "no",
        "brunnel" => tag.val == "tunnel",
        "tunnel" | "covered" | "indoor" => !matches!(tag.val.as_str(), "no" | "false" | "0"),
        "location" => tag.val == "underground",
        "layer" | "level" => tag.val.parse::<i32>().is_ok_and(|level| level < 0),
        _ => false,
    })
}

fn airport_centerline(points: &[Point], size: Vec2) -> Vec<Vec2> {
    let path: Vec<Vec2> = points.iter().map(|p| Vec2::new(p.x, p.y)).collect();
    if path.len() < 4 || path.first() != path.last() {
        return path;
    }
    let Some(edge) = path.windows(2).max_by(|a, b| {
        ((a[1] - a[0]) * size)
            .length_squared()
            .total_cmp(&((b[1] - b[0]) * size).length_squared())
    }) else {
        return Vec::new();
    };
    let axis = ((edge[1] - edge[0]) * size).normalize_or_zero();
    let normal = Vec2::new(-axis.y, axis.x);
    let mut along = (f32::INFINITY, f32::NEG_INFINITY);
    let mut across = (f32::INFINITY, f32::NEG_INFINITY);
    for point in &path {
        let world = *point * size;
        let a = world.dot(axis);
        let b = world.dot(normal);
        along = (along.0.min(a), along.1.max(a));
        across = (across.0.min(b), across.1.max(b));
    }
    let middle = (across.0 + across.1) * 0.5;
    vec![
        (axis * along.0 + normal * middle) / size,
        (axis * along.1 + normal * middle) / size,
    ]
}

fn sample_path(path: &[Vec2], size: Vec2, spacing: f32, mut emit: impl FnMut(Vec2, Vec2)) {
    let mut until_next = spacing * 0.5;
    for edge in path.windows(2) {
        let delta = (edge[1] - edge[0]) * size;
        let length = delta.length();
        if length <= f32::EPSILON {
            continue;
        }
        let tangent = delta / length;
        let normal = Vec2::new(-tangent.y, tangent.x);
        while until_next < length {
            emit(edge[0] + tangent * until_next / size, normal);
            until_next += spacing;
        }
        until_next -= length;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distant_lights_keep_a_minimum_screen_radius() {
        let projection = Projection::Perspective(PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            ..default()
        });
        assert!((light_disc_radius(&projection, 1000.0, 10.0, 2.0).unwrap() - 0.04).abs() < 0.001);
        assert_eq!(
            light_disc_radius(&projection, 1000.0, 500.0, 2.0),
            Some(2.0)
        );
        assert!((light_disc_radius(&projection, 1000.0, 2000.0, 2.0).unwrap() - 3.0).abs() < 0.001);
        assert!((light_disc_radius(&projection, 1000.0, 4000.0, 2.0).unwrap() - 6.0).abs() < 0.001);
    }

    #[test]
    fn orthographic_lights_depend_on_view_size_not_distance() {
        let projection = Projection::Orthographic(OrthographicProjection {
            area: Rect::from_corners(Vec2::ZERO, Vec2::new(1000.0, 4000.0)),
            ..OrthographicProjection::default_3d()
        });
        assert_eq!(light_disc_radius(&projection, 1000.0, 10.0, 2.0), Some(3.0));
        assert_eq!(
            light_disc_radius(&projection, 1000.0, 9000.0, 2.0),
            Some(3.0)
        );
    }

    fn class(value: &str) -> Vec<Tag> {
        vec![Tag {
            key: "class".into(),
            val: value.into(),
        }]
    }

    #[test]
    fn runway_area_is_suppressed_only_when_a_matching_line_covers_it() {
        let area = vec![
            Point::new(-0.4, -0.02),
            Point::new(0.4, -0.02),
            Point::new(0.4, 0.02),
            Point::new(-0.4, 0.02),
            Point::new(-0.4, -0.02),
        ];
        let line = vec![Point::new(-0.4, 0.0), Point::new(0.4, 0.0)];
        let features = vec![(class("runway"), OMTLayer::Aeroway, line)];
        assert!(redundant_airport_polygon(
            &class("runway"),
            &OMTLayer::Aeroway,
            &area,
            &features,
            Vec2::splat(1_000.0)
        ));
        assert!(!redundant_airport_polygon(
            &class("taxiway"),
            &OMTLayer::Aeroway,
            &area,
            &features,
            Vec2::splat(1_000.0)
        ));
        assert!(!redundant_airport_polygon(
            &class("runway"),
            &OMTLayer::Aeroway,
            &area,
            &[],
            Vec2::splat(1_000.0)
        ));
        let parallel = vec![(
            class("runway"),
            OMTLayer::Aeroway,
            vec![Point::new(-0.4, 0.1), Point::new(0.4, 0.1)],
        )];
        assert!(!redundant_airport_polygon(
            &class("runway"),
            &OMTLayer::Aeroway,
            &area,
            &parallel,
            Vec2::splat(1_000.0)
        ));
    }

    #[test]
    fn apron_test_excludes_points_outside_polygon() {
        let points = [
            Point::new(0.0, 0.0),
            Point::new(1.0, 0.0),
            Point::new(1.0, 1.0),
            Point::new(0.0, 1.0),
            Point::new(0.0, 0.0),
        ];
        assert!(inside_polygon(Vec2::splat(0.5), &points));
        assert!(!inside_polygon(Vec2::new(1.5, 0.5), &points));
    }

    #[test]
    fn samples_at_constant_distance_across_segment_boundaries() {
        let mut samples = Vec::new();
        sample_path(
            &[Vec2::ZERO, Vec2::new(0.13, 0.0), Vec2::new(0.35, 0.0)],
            Vec2::splat(100.0),
            10.0,
            |p, _| samples.push(p.x * 100.0),
        );
        assert_eq!(samples.len(), 3);
        for (sample, expected) in samples.iter().zip([5.0, 15.0, 25.0]) {
            assert!((sample - expected).abs() < 0.001);
        }
    }

    #[test]
    fn runway_polygon_centerline_uses_long_axis() {
        let path = airport_centerline(
            &[
                Point::new(-0.4, -0.02),
                Point::new(0.4, -0.02),
                Point::new(0.4, 0.02),
                Point::new(-0.4, 0.02),
                Point::new(-0.4, -0.02),
            ],
            Vec2::splat(1_000.0),
        );
        assert_eq!(path.len(), 2);
        assert!((path[0].x.abs() - 0.4).abs() < 0.0001);
        assert!((path[1].x + path[0].x).abs() < 0.0001);
        assert!(path.iter().all(|point| point.y.abs() < 0.0001));
    }

    #[test]
    fn suppresses_tunnels_and_other_underground_features() {
        for (key, val) in [
            ("brunnel", "tunnel"),
            ("tunnel", "yes"),
            ("tunnel", "culvert"),
            ("covered", "yes"),
            ("location", "underground"),
            ("layer", "-1"),
            ("level", "-1"),
            ("indoor", "yes"),
            ("lit", "no"),
        ] {
            assert!(!is_surface_lit(&[Tag {
                key: key.into(),
                val: val.into(),
            }]));
        }
        for (key, val) in [("brunnel", "bridge"), ("tunnel", "no"), ("layer", "0")] {
            assert!(is_surface_lit(&[Tag {
                key: key.into(),
                val: val.into(),
            }]));
        }
    }
}
