use bevy::{
    asset::RenderAssetUsages,
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
};
use lyon::{math::point, path::Path};
use lyon_tessellation::{
    BuffersBuilder, FillOptions, FillTessellator, StrokeOptions, StrokeTessellator,
};

use crate::{
    cache::MAX_VECTOR_TILE_ZOOM,
    chunk::Chunk,
    mesh::{VertexBuffers, VertexConstructor},
    schema::layer::OMTLayer,
    vector::{GroundPolygon, VectorTile},
};

const SIZE: usize = 512;
const BASE: [u8; 4] = [218, 217, 204, 255];
const WATER: [u8; 4] = [55, 104, 135, 255];

fn style(feature: &GroundPolygon) -> Option<(u8, [u8; 4])> {
    let class = feature
        .tags
        .iter()
        .find(|tag| tag.key == "class")
        .map(|tag| tag.val.as_str());
    match (&feature.layer, class) {
        (OMTLayer::Landuse, Some("residential" | "commercial" | "retail")) => {
            Some((0, [205, 202, 190, 255]))
        }
        (OMTLayer::Landuse, Some("industrial" | "railway" | "construction")) => {
            Some((0, [190, 188, 180, 255]))
        }
        (OMTLayer::Landuse, Some("farmland" | "farmyard")) => Some((1, [198, 196, 159, 255])),
        (OMTLayer::Landcover, Some("farmland")) => Some((1, [198, 196, 159, 255])),
        (OMTLayer::Landuse, Some("grass" | "meadow" | "park" | "recreation_ground"))
        | (OMTLayer::Landcover, Some("grass"))
        | (OMTLayer::Park, _) => Some((2, [163, 190, 146, 255])),
        (OMTLayer::Landuse, Some("forest")) | (OMTLayer::Landcover, Some("wood")) => {
            Some((3, [113, 156, 109, 255]))
        }
        (OMTLayer::Landcover, Some("sand")) => Some((3, [220, 207, 165, 255])),
        (OMTLayer::Landcover, Some("rock")) => Some((3, [167, 162, 149, 255])),
        (OMTLayer::Landcover, Some("wetland")) => Some((3, [133, 171, 153, 255])),
        (OMTLayer::Landcover, Some("ice")) => Some((3, [233, 239, 239, 255])),
        (OMTLayer::Aeroway, Some("apron")) => Some((4, [174, 174, 169, 255])),
        (OMTLayer::Aeroway, Some("runway" | "taxiway")) => Some((5, [124, 127, 125, 255])),
        _ => None,
    }
}

pub(crate) fn build_ground_image(tile: &VectorTile, chunk: &Chunk) -> Image {
    let mut pixels = BASE.repeat(SIZE * SIZE);
    let mut features: Vec<_> = tile
        .ground
        .iter()
        .filter_map(|feature| style(feature).map(|style| (style, feature)))
        .collect();
    features.sort_by_key(|(style, _)| style.0);

    let overzoom = (chunk.z as u8).saturating_sub(MAX_VECTOR_TILE_ZOOM);
    let factor = (1_u32 << overzoom) as f64;
    let x = chunk.x.rem_euclid(factor as i32) as f64;
    let y = chunk.y.rem_euclid(factor as i32) as f64;
    let mut tessellator = FillTessellator::new();
    for ((_, color), feature) in features {
        paint_polygon(
            &mut pixels,
            &feature.polygon,
            color,
            factor,
            x,
            y,
            &mut tessellator,
        );
    }
    let mut stroke_tessellator = StrokeTessellator::new();
    for feature in &tile.ground_lines {
        let class = feature
            .tags
            .iter()
            .find(|tag| tag.key == "class")
            .map(|tag| tag.val.as_str());
        let default_width = match class {
            Some("runway") => 45.0,
            Some("taxiway") => 22.0,
            _ => continue,
        };
        let width = feature
            .tags
            .iter()
            .find(|tag| tag.key == "width")
            .and_then(|tag| tag.val.parse::<f32>().ok())
            .filter(|width| width.is_finite() && *width > 0.0)
            .unwrap_or(default_width);
        let Some(first) = feature.line.0.first() else {
            continue;
        };
        let local = |coord: geo::Coord<f64>| {
            point(
                (((coord.x + 0.5) * factor - x) * SIZE as f64) as f32,
                (((coord.y + 0.5) * factor - y) * SIZE as f64) as f32,
            )
        };
        let mut path = Path::builder();
        path.begin(local(*first));
        for coord in &feature.line.0[1..] {
            path.line_to(local(*coord));
        }
        path.end(false);
        let mut buffers = VertexBuffers::new();
        if let Err(error) = stroke_tessellator.tessellate_path(
            &path.build(),
            &StrokeOptions::default()
                .with_line_width(width * SIZE as f32 / chunk.get_size_in_meters().x),
            &mut BuffersBuilder::new(
                &mut buffers,
                VertexConstructor {
                    color: Color::WHITE,
                },
            ),
        ) {
            warn!("Could not tessellate OSM airport surface: {error}");
            continue;
        }
        for triangle in buffers.indices.as_chunks::<3>().0 {
            let a = Vec2::from_array(buffers.vertices[triangle[0] as usize].position);
            let b = Vec2::from_array(buffers.vertices[triangle[1] as usize].position);
            let c = Vec2::from_array(buffers.vertices[triangle[2] as usize].position);
            rasterize_triangle(&mut pixels, [a, b, c], [124, 127, 125, 255]);
        }
    }
    // Keep terrain beneath water blue where elevation interpolation exposes it.
    for polygon in &tile.water {
        paint_polygon(&mut pixels, polygon, WATER, factor, x, y, &mut tessellator);
    }
    let mut image = Image::new(
        Extent3d {
            width: SIZE as u32,
            height: SIZE as u32,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        pixels,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    );
    image.sampler = bevy::image::ImageSampler::Descriptor(crate::texture::sampler(false));
    if !crate::texture::generate_mipmaps(&mut image) {
        warn!("Could not generate OSM ground mipmaps");
    }
    image
}

fn paint_polygon(
    pixels: &mut [u8],
    polygon: &geo::Polygon<f64>,
    color: [u8; 4],
    factor: f64,
    x: f64,
    y: f64,
    tessellator: &mut FillTessellator,
) {
    let local = |coord: geo::Coord<f64>| {
        point(
            (((coord.x + 0.5) * factor - x) * SIZE as f64) as f32,
            (((coord.y + 0.5) * factor - y) * SIZE as f64) as f32,
        )
    };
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
    let mut buffers = VertexBuffers::new();
    if let Err(error) = tessellator.tessellate_path(
        &path.build(),
        &FillOptions::default(),
        &mut BuffersBuilder::new(
            &mut buffers,
            VertexConstructor {
                color: Color::WHITE,
            },
        ),
    ) {
        warn!("Could not tessellate OSM ground polygon: {error}");
        return;
    }
    for triangle in buffers.indices.as_chunks::<3>().0 {
        let a = Vec2::from_array(buffers.vertices[triangle[0] as usize].position);
        let b = Vec2::from_array(buffers.vertices[triangle[1] as usize].position);
        let c = Vec2::from_array(buffers.vertices[triangle[2] as usize].position);
        rasterize_triangle(pixels, [a, b, c], color);
    }
}

fn rasterize_triangle(pixels: &mut [u8], [a, b, c]: [Vec2; 3], color: [u8; 4]) {
    let min = a.min(b).min(c).floor().max(Vec2::ZERO);
    let max = a.max(b).max(c).ceil().min(Vec2::splat(SIZE as f32));
    let edge = |a: Vec2, b: Vec2, p: Vec2| (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
    let area = edge(a, b, c);
    if area == 0.0 {
        return;
    }
    for y in min.y as usize..max.y as usize {
        for x in min.x as usize..max.x as usize {
            let p = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
            let edges = [edge(a, b, p), edge(b, c, p), edge(c, a, p)];
            if edges.iter().all(|edge| *edge >= 0.0) || edges.iter().all(|edge| *edge <= 0.0) {
                let offset = (y * SIZE + x) * 4;
                pixels[offset..offset + 4].copy_from_slice(&color);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        tag::Tag,
        vector::{GroundLine, GroundPolygon},
    };
    use geo::{LineString, Polygon};

    #[test]
    fn ground_preserves_holes_and_overzoomed_child_bounds() {
        let ring = |points: &[(f64, f64)]| LineString::from(points.to_vec());
        let tile = VectorTile {
            ground: vec![GroundPolygon {
                layer: OMTLayer::Landcover,
                tags: vec![Tag {
                    key: "class".into(),
                    val: "wood".into(),
                }],
                polygon: Polygon::new(
                    ring(&[
                        (-0.5, -0.5),
                        (0.5, -0.5),
                        (0.5, 0.5),
                        (-0.5, 0.5),
                        (-0.5, -0.5),
                    ]),
                    vec![ring(&[
                        (-0.2, -0.2),
                        (0.2, -0.2),
                        (0.2, 0.2),
                        (-0.2, 0.2),
                        (-0.2, -0.2),
                    ])],
                ),
            }],
            ..default()
        };
        let chunk = Chunk {
            x: 0,
            y: 0,
            z: 15,
            elevation_zoom: 12,
            elevation: Handle::default(),
            raster: Handle::default(),
            vector: Handle::default(),
        };
        let image = build_ground_image(&tile, &chunk);
        let pixels = image.data.expect("ground pixels");
        let pixel = |x: usize, y: usize| &pixels[(y * SIZE + x) * 4..][..4];
        assert_eq!(pixel(10, 10), [113, 156, 109, 255]);
        assert_eq!(pixel(450, 450), BASE);
    }

    #[test]
    fn runway_lines_are_rasterized_at_ground_scale() {
        let tile = VectorTile {
            ground_lines: vec![GroundLine {
                tags: vec![Tag {
                    key: "class".into(),
                    val: "runway".into(),
                }],
                line: LineString::from(vec![(-0.3, 0.0), (0.3, 0.0)]),
            }],
            ..default()
        };
        let chunk = Chunk {
            x: 8192,
            y: 8192,
            z: 14,
            elevation_zoom: 12,
            elevation: Handle::default(),
            raster: Handle::default(),
            vector: Handle::default(),
        };
        let image = build_ground_image(&tile, &chunk);
        let pixels = image.data.expect("ground pixels");
        let pixel = |x: usize, y: usize| &pixels[(y * SIZE + x) * 4..][..4];
        assert_eq!(pixel(256, 256), [124, 127, 125, 255]);
        assert_eq!(pixel(256, 200), BASE);
    }

    #[test]
    fn water_underlay_preserves_islands() {
        let tile = VectorTile {
            water: vec![Polygon::new(
                LineString::from(vec![
                    (-0.5, -0.5),
                    (0.5, -0.5),
                    (0.5, 0.5),
                    (-0.5, 0.5),
                    (-0.5, -0.5),
                ]),
                vec![LineString::from(vec![
                    (-0.1, -0.1),
                    (0.1, -0.1),
                    (0.1, 0.1),
                    (-0.1, 0.1),
                    (-0.1, -0.1),
                ])],
            )],
            ..default()
        };
        let chunk = Chunk {
            x: 8,
            y: 5,
            z: 4,
            elevation_zoom: 4,
            elevation: Handle::default(),
            raster: Handle::default(),
            vector: Handle::default(),
        };
        let pixels = build_ground_image(&tile, &chunk)
            .data
            .expect("ground pixels");
        let pixel = |x: usize, y: usize| &pixels[(y * SIZE + x) * 4..][..4];
        assert_eq!(pixel(40, 40), WATER);
        assert_eq!(pixel(256, 256), BASE);
    }
}
