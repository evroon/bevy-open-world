use bevy::{
    asset::RenderAssetUsages,
    mesh::{Indices, PrimitiveTopology},
    pbr::ExtendedMaterial,
    prelude::*,
};
use bevy_terrain::water::{Water, water_material};
use geo::{BooleanOps, Coord, MultiLineString, Rect};
use lyon::{math::point, path::Path};
use lyon_tessellation::{
    BuffersBuilder, FillOptions, FillTessellator, StrokeOptions, StrokeTessellator,
};

use crate::{
    cache::MAX_VECTOR_TILE_ZOOM,
    chunk::Chunk,
    load_data::get_elevation_for_chunk,
    mesh::{VertexBuffers, VertexConstructor},
    vector::VectorTile,
};

#[derive(Resource)]
pub struct MapWaterMaterial(pub Handle<ExtendedMaterial<StandardMaterial, Water>>);

impl FromWorld for MapWaterMaterial {
    fn from_world(world: &mut World) -> Self {
        let mut material = water_material(
            world.resource::<AssetServer>(),
            Color::srgb(0.06, 0.27, 0.38),
        );
        material.base.cull_mode = None;
        Self(
            world
                .resource_mut::<Assets<ExtendedMaterial<StandardMaterial, Water>>>()
                .add(material),
        )
    }
}

pub(crate) fn build_water_mesh(
    tile: &VectorTile,
    chunk: &Chunk,
    heightmap: &Image,
) -> Option<Mesh> {
    let overzoom = (chunk.z as u8).saturating_sub(MAX_VECTOR_TILE_ZOOM);
    let factor = (1_u32 << overzoom) as f64;
    let x = chunk.x.rem_euclid(factor as i32) as f64;
    let y = chunk.y.rem_euclid(factor as i32) as f64;
    let min = Coord {
        x: x / factor - 0.5,
        y: y / factor - 0.5,
    };
    let bounds = Rect::new(
        min,
        Coord {
            x: (x + 1.0) / factor - 0.5,
            y: (y + 1.0) / factor - 0.5,
        },
    )
    .to_polygon();
    let local = |coord: Coord<f64>| {
        point(
            ((coord.x - min.x) * factor - 0.5) as f32,
            ((coord.y - min.y) * factor - 0.5) as f32,
        )
    };
    let mut buffers = VertexBuffers::new();
    for polygon in &tile.water {
        for polygon in bounds.intersection(polygon) {
            let mut path = Path::builder();
            for ring in std::iter::once(polygon.exterior()).chain(polygon.interiors()) {
                if ring.0.len() < 4 {
                    continue;
                }
                path.begin(local(ring.0[0]));
                for coord in &ring.0[1..ring.0.len() - 1] {
                    path.line_to(local(*coord));
                }
                path.end(true);
            }
            if let Err(error) = FillTessellator::new().tessellate_path(
                &path.build(),
                &FillOptions::default(),
                &mut BuffersBuilder::new(
                    &mut buffers,
                    VertexConstructor {
                        color: Color::WHITE,
                    },
                ),
            ) {
                warn!("Could not tessellate OSM water polygon: {error}");
            }
        }
    }
    for waterway in &tile.waterways {
        let lines = bounds.clip(&MultiLineString(vec![waterway.line.clone()]), false);
        for line in lines {
            if line.0.len() < 2 {
                continue;
            }
            let mut path = Path::builder();
            path.begin(local(line.0[0]));
            for coord in &line.0[1..] {
                path.line_to(local(*coord));
            }
            path.end(false);
            if let Err(error) = StrokeTessellator::new().tessellate_path(
                &path.build(),
                &StrokeOptions::default()
                    .with_line_width(waterway.width / chunk.get_size_in_meters().x),
                &mut BuffersBuilder::new(
                    &mut buffers,
                    VertexConstructor {
                        color: Color::WHITE,
                    },
                ),
            ) {
                warn!("Could not tessellate OSM waterway: {error}");
            }
        }
    }
    if buffers.indices.is_empty() {
        return None;
    }
    let positions: Vec<_> = buffers
        .vertices
        .iter()
        .map(|vertex| {
            let [x, z] = vertex.position;
            let height =
                get_elevation_for_chunk(Vec3::new(x, 0.0, z), heightmap, chunk).unwrap_or(0.0);
            [x, height + 0.3, z]
        })
        .collect();
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_NORMAL,
        vec![[0.0, 1.0, 0.0]; positions.len()],
    );
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_UV_0,
        buffers
            .vertices
            .iter()
            .map(|vertex| vertex.uv)
            .collect::<Vec<_>>(),
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_indices(Indices::U32(buffers.indices));
    Some(mesh)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::{
        mesh::VertexAttributeValues,
        render::render_resource::{Extent3d, TextureDimension, TextureFormat},
    };
    use geo::{LineString, Polygon};

    fn ring(points: &[(f64, f64)]) -> LineString<f64> {
        LineString::from(points.to_vec())
    }

    #[test]
    fn overzoomed_water_covers_each_child_without_filling_islands() {
        let tile = VectorTile {
            water: vec![Polygon::new(
                ring(&[
                    (-0.4, -0.4),
                    (0.4, -0.4),
                    (0.4, 0.4),
                    (-0.4, 0.4),
                    (-0.4, -0.4),
                ]),
                vec![ring(&[
                    (-0.1, -0.1),
                    (-0.1, 0.1),
                    (0.1, 0.1),
                    (0.1, -0.1),
                    (-0.1, -0.1),
                ])],
            )],
            ..default()
        };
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
        for x in 0..2 {
            for y in 0..2 {
                let chunk = Chunk {
                    x,
                    y,
                    z: 15,
                    elevation_zoom: 12,
                    elevation: Handle::default(),
                    raster: Handle::default(),
                    vector: Handle::default(),
                };
                let mesh = build_water_mesh(&tile, &chunk, &heightmap).expect("water in child");
                let Some(VertexAttributeValues::Float32x3(positions)) =
                    mesh.attribute(Mesh::ATTRIBUTE_POSITION)
                else {
                    panic!("water positions missing");
                };
                let Some(Indices::U32(indices)) = mesh.indices() else {
                    panic!("water indices missing");
                };
                let area: f32 = indices
                    .chunks_exact(3)
                    .map(|triangle| {
                        let [a, b, c] = triangle else { unreachable!() };
                        let [ax, _, az] = positions[*a as usize];
                        let [bx, _, bz] = positions[*b as usize];
                        let [cx, _, cz] = positions[*c as usize];
                        ((bx - ax) * (cz - az) - (bz - az) * (cx - ax)).abs() / 2.0
                    })
                    .sum();
                assert!((area - 0.6).abs() < 0.0001, "{area}");
                assert!(
                    positions
                        .iter()
                        .all(|p| p[0].abs() <= 0.5 && p[2].abs() <= 0.5)
                );
            }
        }
    }
}
