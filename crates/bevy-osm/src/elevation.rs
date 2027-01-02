use std::f32::consts::PI;

use bevy::{
    color::palettes::css::{
        BLUE, FUCHSIA, GHOST_WHITE, GREEN, INDIAN_RED, INDIGO, LIMEGREEN, ORANGE, POWDER_BLUE, RED,
        SALMON, TEAL, WHITE,
    },
    math::Affine2,
};
use bevy_terrain::{
    mesh::{HeightMap, build_mesh_data, iterate_mesh_vertices},
    quadtree::ChunkLoaded,
};

use crate::{
    chunk::Chunk,
    config::{OSMConfig, RasterTileSource},
};
use bevy::prelude::*;

pub const TILE_VERTEX_COUNT: i32 = 64;
pub const TILE_PIXEL_COUNT: i32 = 512;
const DOWNSAMPLE_FACTOR: i32 = TILE_PIXEL_COUNT / TILE_VERTEX_COUNT;

/// Source: https://github.com/tilezen/joerd/blob/master/docs/formats.md
pub fn elevation_color_to_height_meters(c: Color) -> f32 {
    let lin_color = c.to_srgba();
    (lin_color.red * 256.0 * 255.0 + lin_color.green * 255.0 + lin_color.blue * (255.0 / 256.0))
        - 32768.0
}

pub fn get_elevation_local(image: &Image, local_coords: IVec2) -> f32 {
    get_elevation_at_pixel(image, local_elevation_pixel(local_coords, 1, IVec2::ZERO))
}

pub fn get_elevation_local_for_chunk(image: &Image, local_coords: IVec2, chunk: &Chunk) -> f32 {
    get_elevation_at_pixel(image, chunk_elevation_pixel(local_coords, chunk))
}

fn chunk_elevation_pixel(local_coords: IVec2, chunk: &Chunk) -> IVec2 {
    let overzoom = (chunk.z as u8).saturating_sub(chunk.elevation_zoom);
    let factor = 1_i32 << overzoom;
    let subtile = IVec2::new(chunk.x.rem_euclid(factor), chunk.y.rem_euclid(factor));
    local_elevation_pixel(local_coords, factor, subtile)
}

fn local_elevation_pixel(local_coords: IVec2, factor: i32, subtile: IVec2) -> IVec2 {
    let sample_pixel = |local: i32, offset: i32| {
        ((offset * TILE_VERTEX_COUNT + local) * DOWNSAMPLE_FACTOR + factor / 2) / factor
    };
    IVec2::new(
        sample_pixel(local_coords.x, subtile.x),
        sample_pixel(local_coords.y, subtile.y),
    )
}

fn get_elevation_at_pixel(image: &Image, pixel: IVec2) -> f32 {
    elevation_color_to_height_meters(
        image
            .get_color_at(
                // Clamp to border
                pixel.x.clamp(0, TILE_PIXEL_COUNT - 1) as u32,
                pixel.y.clamp(0, TILE_PIXEL_COUNT - 1) as u32,
            )
            .unwrap(),
    )
}

fn debug_material(
    materials: &mut ResMut<Assets<StandardMaterial>>,
    chunk: &Chunk,
) -> MeshMaterial3d<StandardMaterial> {
    MeshMaterial3d(materials.add(StandardMaterial {
        base_color: match chunk.z {
            11 => TEAL.into(),
            12 => FUCHSIA.into(),
            13 => RED.into(),
            14 => GREEN.into(),
            15 => BLUE.into(),
            16 => INDIGO.into(),
            17 => ORANGE.into(),
            18 => POWDER_BLUE.into(),
            19 => LIMEGREEN.into(),
            20 => GHOST_WHITE.into(),
            21 => INDIAN_RED.into(),
            22 => SALMON.into(),
            _ => WHITE.into(),
        },
        ..Default::default()
    }))
}

pub fn spawn_elevation_meshes(
    commands: &mut Commands,
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<StandardMaterial>>,
    heightmap: &Image,
    entity: Entity,
    chunk: Chunk,
    config: &Res<OSMConfig>,
) -> Handle<StandardMaterial> {
    let heights = iterate_mesh_vertices(IVec2::splat(TILE_VERTEX_COUNT), Rect::EMPTY)
        .map(|(x_local, y_local, ..)| {
            (
                (x_local, y_local),
                get_elevation_local_for_chunk(heightmap, IVec2::new(x_local, y_local), &chunk),
            )
        })
        .collect::<HeightMap>();

    let material = if !config.vector_ground && config.raster_tile_source == RasterTileSource::Debug
    {
        debug_material(materials, &chunk)
    } else {
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color_texture: (!config.vector_ground).then_some(chunk.raster),
            uv_transform: Affine2::from_angle_translation(PI * 0.5, Vec2::new(1.0, 0.0)),
            perceptual_roughness: 0.8,
            ..Default::default()
        }))
    };

    let mesh = commands
        .spawn((
            Mesh3d(meshes.add(build_mesh_data(heights, IVec2::splat(TILE_VERTEX_COUNT)))),
            material.clone(),
        ))
        .id();
    commands.entity(entity).insert(ChunkLoaded);
    commands.entity(entity).add_child(mesh);
    material.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terrarium_pixels_decode_to_meters() {
        assert!(elevation_color_to_height_meters(Color::srgb_u8(128, 0, 0)).abs() < 0.01);
        assert!(
            (elevation_color_to_height_meters(Color::srgb_u8(128, 42, 128)) - 42.5).abs() < 0.01
        );
    }

    #[test]
    fn overzoomed_chunks_sample_their_subtile_of_the_mapterhorn_parent() {
        let chunk = Chunk {
            x: 4_263,
            y: 2_991,
            z: 13,
            elevation_zoom: 12,
            elevation: Handle::default(),
            raster: Handle::default(),
            vector: Handle::default(),
        };

        assert_eq!(
            chunk_elevation_pixel(IVec2::ZERO, &chunk),
            IVec2::splat(256)
        );
        assert_eq!(
            chunk_elevation_pixel(IVec2::splat(63), &chunk),
            IVec2::splat(508)
        );
        assert_eq!(
            crate::cache::mapterhorn_tile_for_chunk((chunk.z as u8, chunk.x, chunk.y)),
            (12, 2_131, 1_495)
        );
    }

    #[test]
    fn missing_tile_parent_samples_the_correct_quadrant() {
        let chunk = Chunk {
            x: 6,
            y: 5,
            z: 4,
            elevation_zoom: 3,
            elevation: Handle::default(),
            raster: Handle::default(),
            vector: Handle::default(),
        };
        assert_eq!(
            chunk_elevation_pixel(IVec2::ZERO, &chunk),
            IVec2::new(0, 256)
        );
        assert_eq!(
            chunk_elevation_pixel(IVec2::splat(63), &chunk),
            IVec2::new(252, 508)
        );
    }
}
