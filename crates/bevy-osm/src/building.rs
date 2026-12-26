use bevy::mesh::{Indices, PrimitiveTopology, VertexAttributeValues};
use bevy::prelude::*;
use geo::algorithm::TriangulateEarcut;
use geo::{LineString, Winding};
use geo_types::Polygon;
use lyon::geom::Point;
use std::f32::consts::FRAC_PI_2;
use std::ops::Sub;

use crate::mesh::BuildingInstruction;
use crate::osm_types::BuildingClass;

#[derive(Component, Debug)]
pub struct Building {
    pub _class: Option<BuildingClass>,
    pub translate: [f32; 2],
    pub height: f32,
    pub line: Vec<[f32; 2]>,
    pub vertices: Vec<[f32; 3]>,
    pub triangle_indices: Vec<u32>,
}

impl Building {
    pub fn get_translation(&self) -> Vec3 {
        Vec3::new(self.translate[0], 0.0, self.translate[1])
    }
}

pub fn polygon_building(
    building_instruction: &BuildingInstruction,
    polygon: Vec<Point<f32>>,
) -> Building {
    let origin = polygon[0];
    let mut polygon = Polygon::new(
        LineString::from(
            polygon
                .iter()
                .rev()
                .map(|v| v.to_tuple())
                .collect::<Vec<(f32, f32)>>(),
        ),
        vec![],
    );

    polygon.exterior_mut(|exterior| {
        if exterior.is_ccw() {
            exterior.make_cw_winding();
        }
    });

    let line: Vec<[f32; 2]> = polygon
        .exterior()
        .coords()
        .map(|c| [(c.x), (c.y)])
        .collect();

    let triangles = polygon.earcut_triangles_raw();

    Building {
        _class: building_instruction.class,
        translate: [origin.x, origin.y],
        height: building_instruction.height,
        line,
        vertices: triangles
            .vertices
            .iter()
            .map(|i| [i[0], building_instruction.height, i[1]])
            .collect(),
        triangle_indices: triangles
            .triangle_indices
            .iter()
            .map(|i| *i as u32)
            .collect(),
    }
}

pub fn build_building_mesh(building: &Building) -> Mesh {
    let mut wall_mesh = build_wall_mesh(building);

    wall_mesh
        .merge(&build_roof_mesh(building))
        .expect("could not merge meshes");

    wall_mesh
}

fn build_wall_mesh(building: &Building) -> Mesh {
    let wall = Wall::new(&building.line, building.height);

    let mut wall_mesh = Mesh::new(PrimitiveTopology::TriangleList, Default::default());

    wall_mesh.insert_attribute(
        Mesh::ATTRIBUTE_POSITION,
        VertexAttributeValues::from(wall.vertices),
    );
    wall_mesh.insert_attribute(
        Mesh::ATTRIBUTE_NORMAL,
        VertexAttributeValues::from(wall.normals),
    );
    wall_mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, VertexAttributeValues::from(wall.uvs));
    wall_mesh.insert_indices(Indices::U32(wall.indices));
    wall_mesh.compute_normals();

    wall_mesh
}

pub(crate) fn build_roof_mesh(building: &Building) -> Mesh {
    let mut roof_mesh = Mesh::new(PrimitiveTopology::TriangleList, Default::default());
    roof_mesh.insert_attribute(
        Mesh::ATTRIBUTE_POSITION,
        VertexAttributeValues::from(building.vertices.clone()),
    );
    roof_mesh.insert_attribute(
        Mesh::ATTRIBUTE_NORMAL,
        VertexAttributeValues::from(
            building
                .vertices
                .iter()
                .map(|_| [0., 1., 0.])
                .collect::<Vec<[f32; 3]>>(),
        ),
    );
    roof_mesh.insert_attribute(
        Mesh::ATTRIBUTE_UV_0,
        VertexAttributeValues::from(
            building
                .vertices
                .clone()
                .iter()
                .map(|p| [p[0], p[2]])
                .collect::<Vec<[f32; 2]>>(),
        ),
    );
    let mut bs = building.triangle_indices.clone();
    bs.reverse();
    roof_mesh.insert_indices(Indices::U32(bs));

    roof_mesh
}

pub(crate) fn build_facade_mesh(
    building: &Building,
    chunk_size: Vec2,
    windows: bool,
    has_windows: bool,
) -> Option<Mesh> {
    let mut mesh = build_wall_mesh(building);
    let mut uvs = Vec::with_capacity(building.line.len().saturating_sub(1) * 4);
    let mut indices = Vec::new();
    for (i, pair) in building.line.windows(2).enumerate() {
        let delta = Vec2::from_array(pair[1]) - Vec2::from_array(pair[0]);
        let width = (delta * chunk_size).length() / 8.0;
        let height = building.height / 12.0;
        uvs.extend([[0.0, height], [0.0, 0.0], [width, height], [width, 0.0]]);
        if (has_windows && width >= 0.5) == windows {
            let i = i as u32 * 4;
            indices.extend([i, i + 2, i + 1, i + 2, i + 3, i + 1]);
        }
    }
    if indices.is_empty() {
        return None;
    }
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_indices(Indices::U32(indices));
    Some(mesh)
}

pub(crate) fn build_textured_roof_mesh(
    building: &Building,
    chunk_size: Vec2,
    scale: Option<f32>,
) -> Mesh {
    let mut mesh = build_roof_mesh(building);
    let points: Vec<Vec2> = building
        .vertices
        .iter()
        .map(|p| Vec2::new(p[0], p[2]) * chunk_size)
        .collect();
    let min = points
        .iter()
        .copied()
        .fold(Vec2::splat(f32::INFINITY), Vec2::min);
    let max = points
        .iter()
        .copied()
        .fold(Vec2::splat(f32::NEG_INFINITY), Vec2::max);
    let size = scale
        .map(Vec2::splat)
        .unwrap_or((max - min).max(Vec2::splat(0.001)));
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_UV_0,
        points
            .iter()
            .map(|point| ((*point - min) / size).to_array())
            .collect::<Vec<_>>(),
    );
    mesh
}

#[derive(Component, Debug)]
pub struct Wall {
    pub points: Vec<Vec3>,
    pub indices: Vec<u32>,
    pub norm: Vec<Vec3>,
    pub vertices: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
}

impl Wall {
    pub fn empty() -> Self {
        Wall {
            points: vec![],
            indices: vec![],
            norm: vec![],
            vertices: vec![],
            normals: vec![],
            uvs: vec![],
        }
    }
    pub fn new(line: &[[f32; 2]], height: f32) -> Self {
        let mut wall = Wall::empty();
        wall.points = line
            .iter()
            .map(|pos| Vec3::new(pos[0], 0., pos[1]))
            .collect::<Vec<Vec3>>();

        let heightv: Vec3 = Vec3::Y * height;
        let material_lenght = 1.;
        let mut len: f32 = 0.;
        let points_len = wall.points.len();

        for (i, p) in wall.points.iter().enumerate() {
            let last: bool = i + 1 == points_len;
            let ix2: u32 = i as u32 * 4;
            if !last {
                let (i1, i2) = ([ix2, ix2 + 2, ix2 + 1], [ix2 + 2, ix2 + 3, ix2 + 1]); // Yto-Z
                wall.indices.extend(i1);
                wall.indices.extend(i2);
                let point_next = wall.points[i + 1];
                let dir: Vec3 = (point_next - *p).normalize();
                let norm = Quat::from_rotation_y(-FRAC_PI_2).mul_vec3(dir); // Yto-Z
                wall.norm.push(norm);
                let i_next: usize = if last { 0 } else { i + 1 };
                let point: Vec3 = *p;
                let point_next: Vec3 = wall.points[i_next];
                wall.vertices.push((point).into());
                wall.vertices.push((point + heightv).into());
                wall.vertices.push((point_next).into());
                wall.vertices.push((point_next + heightv).into());

                let diff = point_next.sub(point).length();
                wall.uvs.push([len / material_lenght, 0.]);
                wall.uvs.push([len / material_lenght, 1.]);
                wall.uvs.push([len / material_lenght, 0.]);
                wall.uvs.push([len / material_lenght, 1.]);

                let norm_arr = norm.to_array();
                wall.normals.push(norm_arr);
                wall.normals.push(norm_arr);
                wall.normals.push(norm_arr);
                wall.normals.push(norm_arr);
                len += diff;
            }
        }
        wall
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facade_uvs_use_world_dimensions() {
        let building = Building {
            _class: None,
            translate: [0.0, 0.0],
            height: 24.0,
            line: vec![[0.0, 0.0], [0.1, 0.0], [0.1, 0.2]],
            vertices: vec![],
            triangle_indices: vec![],
        };
        let mesh = build_facade_mesh(&building, Vec2::new(160.0, 80.0), true, true).unwrap();
        let Some(VertexAttributeValues::Float32x2(uvs)) = mesh.attribute(Mesh::ATTRIBUTE_UV_0)
        else {
            panic!("facade UVs missing");
        };
        assert_eq!(
            uvs,
            &vec![
                [0.0, 2.0],
                [0.0, 0.0],
                [2.0, 2.0],
                [2.0, 0.0],
                [0.0, 2.0],
                [0.0, 0.0],
                [2.0, 2.0],
                [2.0, 0.0],
            ]
        );
    }

    #[test]
    fn facade_selects_windowless_short_edges_and_roof_uv_scales() {
        let building = Building {
            _class: None,
            translate: [0.0, 0.0],
            height: 12.0,
            line: vec![[0.0, 0.0], [0.01, 0.0], [0.1, 0.0]],
            vertices: vec![[0.0, 12.0, 0.0], [0.1, 12.0, 0.0], [0.1, 12.0, 0.2]],
            triangle_indices: vec![0, 1, 2],
        };
        let size = Vec2::splat(100.0);
        assert_eq!(
            build_facade_mesh(&building, size, false, true)
                .unwrap()
                .indices()
                .unwrap()
                .len(),
            6
        );
        assert_eq!(
            build_facade_mesh(&building, size, true, true)
                .unwrap()
                .indices()
                .unwrap()
                .len(),
            6
        );
        assert!(build_facade_mesh(&building, size, true, false).is_none());
        let mut facade = build_facade_mesh(&building, size, true, true).unwrap();
        assert!(facade.generate_tangents().is_ok());
        let roof = build_textured_roof_mesh(&building, size, Some(10.0));
        assert_eq!(
            roof.attribute(Mesh::ATTRIBUTE_UV_0),
            Some(&VertexAttributeValues::Float32x2(vec![
                [0.0, 0.0],
                [1.0, 0.0],
                [1.0, 2.0]
            ]))
        );
        let roof = build_textured_roof_mesh(&building, size, None);
        assert_eq!(
            roof.attribute(Mesh::ATTRIBUTE_UV_0),
            Some(&VertexAttributeValues::Float32x2(vec![
                [0.0, 0.0],
                [1.0, 0.0],
                [1.0, 1.0]
            ]))
        );
    }
}
