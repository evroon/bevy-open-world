use std::collections::HashSet;

use bevy::{
    asset::AssetId,
    color::Srgba,
    image::{ImageAddressMode, ImageSamplerDescriptor},
    prelude::*,
    render::render_resource::TextureFormat,
};

use crate::{chunk::Chunk, material::MapMaterialHandle};

pub(crate) fn sampler(repeat: bool) -> ImageSamplerDescriptor {
    let mut sampler = ImageSamplerDescriptor::default();
    if repeat {
        sampler.address_mode_u = ImageAddressMode::Repeat;
        sampler.address_mode_v = ImageAddressMode::Repeat;
    }
    sampler.set_anisotropic_filter(16);
    sampler
}

pub(crate) fn prepare_map_textures(
    map_materials: Res<MapMaterialHandle>,
    chunks: Query<&Chunk>,
    mut images: ResMut<Assets<Image>>,
    mut unsupported: Local<HashSet<AssetId<Image>>>,
) {
    let mut visited = HashSet::new();
    let raster_tiles = chunks
        .iter()
        .filter(|chunk| chunk.raster != chunk.elevation)
        .map(|chunk| &chunk.raster);
    for handle in map_materials.textures.iter().chain(raster_tiles) {
        let id = handle.id();
        if !visited.insert(id) || unsupported.contains(&id) {
            continue;
        }
        let Some(image) = images.get(id) else {
            continue;
        };
        if image.texture_descriptor.mip_level_count > 1 || image.width().max(image.height()) <= 1 {
            continue;
        }
        let mut image = images.get_mut(id).expect("image was just found");
        if !generate_mipmaps(&mut image) {
            warn!("Cannot generate mipmaps for map texture {id:?}");
            unsupported.insert(id);
        }
    }
}

pub(crate) fn generate_mipmaps(image: &mut Image) -> bool {
    let format = image.texture_descriptor.format;
    let bytes_per_channel = match format {
        TextureFormat::Rgba8Unorm | TextureFormat::Rgba8UnormSrgb => 1,
        TextureFormat::Rgba16Unorm => 2,
        _ => return false,
    };
    let Some(mut data) = image.data.take() else {
        return false;
    };
    let srgb = format == TextureFormat::Rgba8UnormSrgb;
    let mut width = image.width() as usize;
    let mut height = image.height() as usize;
    let pixel_size = 4 * bytes_per_channel;
    if data.len() != width * height * pixel_size {
        image.data = Some(data);
        return false;
    }
    let mut offset = 0;
    let mut levels = 1;
    while width > 1 || height > 1 {
        let next_width = (width / 2).max(1);
        let next_height = (height / 2).max(1);
        let mut next = Vec::with_capacity(next_width * next_height * pixel_size);
        for y in 0..next_height {
            for x in 0..next_width {
                for channel in 0..4 {
                    let mut sum = 0.0;
                    let mut count = 0;
                    for sy in (y * height / next_height)..((y + 1) * height / next_height) {
                        for sx in (x * width / next_width)..((x + 1) * width / next_width) {
                            let i = offset
                                + (sy * width + sx) * pixel_size
                                + channel * bytes_per_channel;
                            let value = if bytes_per_channel == 1 {
                                data[i] as f32 / 255.0
                            } else {
                                u16::from_le_bytes([data[i], data[i + 1]]) as f32 / 65535.0
                            };
                            sum += if srgb && channel < 3 {
                                Srgba::gamma_function(value)
                            } else {
                                value
                            };
                            count += 1;
                        }
                    }
                    let average = sum / count as f32;
                    let average = if srgb && channel < 3 {
                        Srgba::gamma_function_inverse(average)
                    } else {
                        average
                    };
                    if bytes_per_channel == 1 {
                        next.push((average * 255.0).round() as u8);
                    } else {
                        next.extend_from_slice(&((average * 65535.0).round() as u16).to_le_bytes());
                    }
                }
            }
        }
        offset = data.len();
        data.extend(next);
        width = next_width;
        height = next_height;
        levels += 1;
    }
    image.data = Some(data);
    image.texture_descriptor.mip_level_count = levels;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::{
        asset::RenderAssetUsages,
        render::render_resource::{Extent3d, TextureDimension},
    };

    fn image(format: TextureFormat, data: Vec<u8>) -> Image {
        Image::new(
            Extent3d {
                width: 2,
                height: 2,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            data,
            format,
            RenderAssetUsages::default(),
        )
    }

    #[test]
    fn mipmaps_average_srgb_in_linear_space_and_alpha_linearly() {
        let mut image = image(
            TextureFormat::Rgba8UnormSrgb,
            vec![
                0, 0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0, 255, 255, 255, 255,
            ],
        );
        assert!(generate_mipmaps(&mut image));
        assert_eq!(image.texture_descriptor.mip_level_count, 2);
        assert_eq!(&image.data.unwrap()[16..], &[188, 188, 188, 128]);
    }

    #[test]
    fn mipmaps_preserve_linear_sixteen_bit_data() {
        let pixels: Vec<u8> = [0_u16, 65535, 0, 65535]
            .into_iter()
            .flat_map(|value| [value; 4].into_iter().flat_map(u16::to_le_bytes))
            .collect();
        let mut image = image(TextureFormat::Rgba16Unorm, pixels);
        assert!(generate_mipmaps(&mut image));
        assert_eq!(
            &image.data.unwrap()[32..],
            &[0, 128, 0, 128, 0, 128, 0, 128]
        );
    }

    #[test]
    fn mipmaps_include_odd_edges() {
        let mut image = Image::new(
            Extent3d {
                width: 3,
                height: 1,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            vec![0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255, 255],
            TextureFormat::Rgba8Unorm,
            RenderAssetUsages::default(),
        );
        assert!(generate_mipmaps(&mut image));
        assert_eq!(&image.data.unwrap()[12..], &[85, 85, 85, 255]);
    }

    #[test]
    fn sampler_keeps_repeat_and_clamp_addressing() {
        let repeated = sampler(true);
        assert_eq!(repeated.address_mode_u, ImageAddressMode::Repeat);
        assert_eq!(repeated.address_mode_v, ImageAddressMode::Repeat);
        assert_eq!(repeated.anisotropy_clamp, 16);
        let raster = sampler(false);
        assert_eq!(raster.address_mode_u, ImageAddressMode::ClampToEdge);
        assert_eq!(raster.address_mode_v, ImageAddressMode::ClampToEdge);
        assert_eq!(raster.anisotropy_clamp, 16);
    }
}
