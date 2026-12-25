use std::collections::HashMap;

use bevy::{
    mesh::{Indices, PrimitiveTopology},
    prelude::*,
};
use lyon::math::Point;

use crate::{
    chunk::Chunk, load_data::get_elevation_for_chunk, mesh::LightColor, schema::layer::OMTLayer,
    tag::Tag,
};

#[derive(Default)]
struct LightMesh {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    indices: Vec<u32>,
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
}

impl LightMeshes {
    fn ground_light(&mut self, color: LightColor, point: Vec2, chunk: &Chunk, heightmap: &Image) {
        self.add_ground_light(color, point, point, chunk, heightmap);
    }

    fn add_ground_light(
        &mut self,
        color: LightColor,
        point: Vec2,
        elevation_point: Vec2,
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
        let radius = Vec2::splat(4.0) / size;
        let y = height + 1.5;
        let center = Vec3::new(point.x, y, point.y);
        let x = Vec3::X * radius.x;
        let z = Vec3::Z * radius.y;
        self.surfaces.entry(color).or_default().quad(
            [
                center - x - z,
                center - x + z,
                center + x + z,
                center + x - z,
            ],
            Vec3::Y,
        );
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
                // Tile-clipped ends are not runway thresholds.
                if end.abs().max_element() >= 0.48 {
                    continue;
                }
                let direction = ((end - next) * size).normalize_or_zero();
                if direction == Vec2::ZERO {
                    continue;
                }
                let perpendicular = Vec2::new(-direction.y, direction.x);
                for step in 1..=30 {
                    let point = end + direction * (step as f32 * 30.0) / size;
                    self.add_ground_light(
                        LightColor::Approach,
                        point,
                        point.clamp(Vec2::splat(-0.499), Vec2::splat(0.499)),
                        chunk,
                        heightmap,
                    );
                    if step == 10 {
                        for offset in [-12.0, -6.0, 6.0, 12.0] {
                            let point = point + perpendicular * offset / size;
                            self.add_ground_light(
                                LightColor::Approach,
                                point,
                                point.clamp(Vec2::splat(-0.499), Vec2::splat(0.499)),
                                chunk,
                                heightmap,
                            );
                        }
                    }
                }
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

    pub(crate) fn into_meshes(self) -> (Vec<(LightColor, Mesh)>, Option<Mesh>) {
        let windows = (!self.windows.positions.is_empty()).then(|| self.windows.into_mesh());
        let surfaces = self
            .surfaces
            .into_iter()
            .map(|(color, mesh)| (color, mesh.into_mesh()))
            .collect();
        (surfaces, windows)
    }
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
