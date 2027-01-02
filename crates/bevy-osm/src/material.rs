use bevy::{
    color::LinearRgba,
    image::{ImageLoaderSettings, ImageSampler},
    prelude::{
        Assets, Color, Cuboid, FromWorld, Handle, Image, Mesh, Resource, StandardMaterial, Vec3,
        World, default,
    },
};
use std::collections::HashMap;
use strum::IntoEnumIterator;

use crate::{mesh::LightColor, osm_types::BuildingClass};

pub const FACADE_TEXTURES: [&str; 9] = [
    "glass",
    "plaster_wall",
    "plaster_window",
    "brick_wall",
    "brick_window",
    "wood_wall",
    "wood_window",
    "block_wall",
    "block_window",
];
pub const ROOF_TEXTURES: [&str; 12] = [
    "generic1", "generic2", "generic3", "generic4", "tiles", "metal", "concrete", "thatch",
    "eternit", "grass", "glass", "tar",
];
const ROAD_TEXTURES: [(&str, &str, &str); 15] = [
    ("asphalt_road", "asphalt", "common"),
    ("asphalt_unmarked_road", "asphalt", "common"),
    ("concrete_road", "asphalt", "common"),
    ("concrete_unmarked_road", "asphalt", "common"),
    ("wood_road", "wood_road", "wood_road"),
    ("dirt_road", "dirt_road", "dirt_road"),
    ("sand_road", "sand_road", "sand_road"),
    ("railway", "railway", "railway"),
    ("cobblestone", "cobblestone", "common"),
    ("railway_top", "railway", "railway"),
    ("rail", "railway", "railway"),
    ("cycleway", "common", "common"),
    ("pavement", "common", "common"),
    ("asphalt", "asphalt", "common"),
    ("gravel", "gravel", "gravel"),
];

pub(crate) fn road_texture(tags: &[crate::tag::Tag]) -> usize {
    let tag = |key: &str| tags.iter().find(|t| t.key == key).map(|t| t.val.as_str());
    if tag("class") == Some("rail") {
        return 7;
    }
    if tag("class") == Some("path") {
        return match (tag("subclass"), tag("surface")) {
            (Some("cycleway"), _) => 11,
            (_, Some("asphalt")) => 13,
            (_, Some("gravel" | "fine_gravel")) => 14,
            (_, Some("wood")) => 4,
            (_, Some("dirt" | "earth" | "ground" | "unpaved")) => 5,
            (_, Some("sand")) => 6,
            (_, Some("cobblestone" | "sett")) => 8,
            _ => 12,
        };
    }
    let marked = matches!(tag("class"), Some("motorway" | "primary" | "trunk"));
    match tag("surface") {
        Some("concrete" | "concrete:plates") => {
            if marked {
                2
            } else {
                3
            }
        }
        Some("wood") => 4,
        Some("dirt" | "earth" | "ground" | "unpaved") => 5,
        Some("sand") => 6,
        Some("cobblestone" | "sett") => 8,
        Some("gravel" | "fine_gravel") => 14,
        _ => {
            if marked {
                0
            } else {
                1
            }
        }
    }
}

/// Returns the wall and window texture indices and the roof texture index.
pub(crate) fn building_textures(
    tags: &[crate::tag::Tag],
    height: f32,
    seed: usize,
) -> (usize, usize, usize, bool) {
    let tag = |key: &str| tags.iter().find(|t| t.key == key).map(|t| t.val.as_str());
    let material = tag("building:material").or_else(|| tag("material"));
    let (wall, window) = match material {
        Some("glass" | "mirror") => (0, 0),
        Some("brick") => (3, 4),
        Some("wood") => (5, 6),
        Some("cement_block" | "block") => (7, 8),
        None if height >= 45.0 && seed.is_multiple_of(4) => (0, 0),
        _ => (1, 2),
    };
    let roof = match tag("roof:material") {
        Some("tiles" | "tile") => 4,
        Some("metal") => 5,
        Some("concrete") => 6,
        Some("thatch") => 7,
        Some("eternit") => 8,
        Some("grass") => 9,
        Some("glass") => 10,
        Some("tar") => 11,
        _ => seed % 4,
    };
    (wall, window, roof, tag("building:windows") != Some("no"))
}

pub(crate) fn roof_texture_scale(index: usize) -> Option<f32> {
    [
        None,
        None,
        None,
        None,
        Some(3.0),
        Some(4.0),
        Some(10.0),
        Some(8.0),
        Some(5.0),
        Some(12.0),
        Some(4.0),
        Some(4.0),
    ][index]
}

type Reflectance = f32;
type Roughness = f32;
pub trait MaterialForBuilding {
    fn to_material_params(&self) -> (Reflectance, Roughness);
}

const DEFAULT_MATERIAL_PROPS: (Reflectance, Roughness) = (0.6, 0.5);
impl MaterialForBuilding for BuildingClass {
    fn to_material_params(&self) -> (Reflectance, Roughness) {
        match self {
            BuildingClass::Commercial => (0.3, 0.8),
            _ => DEFAULT_MATERIAL_PROPS,
        }
    }
}

#[derive(Resource)]
pub struct MapMaterialHandle {
    pub roof: Handle<StandardMaterial>,
    pub roofs: HashMap<BuildingClass, Handle<StandardMaterial>>,
    pub walls: HashMap<BuildingClass, Handle<StandardMaterial>>,
    pub lights: HashMap<LightColor, Handle<StandardMaterial>>,
    pub windows: Handle<StandardMaterial>,
    pub unknown_building: Handle<StandardMaterial>,
    pub textured_facades: Vec<Handle<StandardMaterial>>,
    pub textured_roofs: Vec<Handle<StandardMaterial>>,
    pub textured_roads: Vec<Handle<StandardMaterial>>,
    pub glowing_facades: Vec<Handle<StandardMaterial>>,
    pub unknown_building_roof: Handle<StandardMaterial>,
    pub textures: Vec<Handle<Image>>,
}
impl FromWorld for MapMaterialHandle {
    fn from_world(world: &mut World) -> Self {
        let asset_server = world.resource::<bevy::prelude::AssetServer>();
        let load = |path: String, srgb: bool| -> Handle<Image> {
            asset_server
                .load_builder()
                .with_settings(move |settings: &mut ImageLoaderSettings| {
                    settings.is_srgb = srgb;
                    settings.sampler = ImageSampler::Descriptor(crate::texture::sampler(true));
                })
                .load(path)
        };
        // streets.gl packs roughness/metallic in R/G; the converted maps use Bevy's G/B layout.
        let facades: Vec<_> = FACADE_TEXTURES
            .iter()
            .map(|name| {
                let prefix = if *name == "glass" {
                    "textures/streets-gl/glass".to_owned()
                } else {
                    format!("textures/streets-gl/facades/{name}")
                };
                (
                    load(format!("{prefix}_diffuse.png"), true),
                    load(format!("{prefix}_normal.png"), false),
                    load(format!("{prefix}_metallic_roughness.png"), false),
                )
            })
            .collect();
        let roof_textures: Vec<_> = ROOF_TEXTURES
            .iter()
            .map(|name| {
                let prefix = format!("textures/streets-gl/roofs/{name}");
                (
                    load(format!("{prefix}_diffuse.png"), true),
                    load(format!("{prefix}_normal.png"), false),
                    load(
                        format!(
                            "textures/streets-gl/roofs/{}_metallic_roughness.png",
                            if name.starts_with("generic") {
                                "common"
                            } else {
                                name
                            }
                        ),
                        false,
                    ),
                )
            })
            .collect();
        let road_textures: Vec<_> = ROAD_TEXTURES
            .iter()
            .map(|(diffuse, normal, mask)| {
                let prefix = "textures/streets-gl/surfaces";
                (
                    load(format!("{prefix}/{diffuse}_diffuse.png"), true),
                    load(format!("{prefix}/{normal}_normal.png"), false),
                    load(format!("{prefix}/{mask}_metallic_roughness.png"), false),
                )
            })
            .collect();
        let glass_glow = load("textures/streets-gl/glass_glow.png".into(), true);
        let window_glow = [
            load("textures/streets-gl/facades/window0_glow.png".into(), true),
            load("textures/streets-gl/facades/window1_glow.png".into(), true),
        ];
        let textures = facades
            .iter()
            .chain(&roof_textures)
            .chain(&road_textures)
            .flat_map(|(diffuse, normal, mask)| [diffuse.clone(), normal.clone(), mask.clone()])
            .chain([glass_glow.clone()])
            .chain(window_glow.iter().cloned())
            .collect();
        let mut standard_materials = world.resource_mut::<Assets<StandardMaterial>>();
        let mut textured_facades = Vec::new();
        let mut glowing_facades = Vec::new();
        for (index, (diffuse, normal, mask)) in facades.into_iter().enumerate() {
            for window_glow in &window_glow {
                let glow = match index {
                    0 => Some(glass_glow.clone()),
                    2 | 4 | 6 | 8 => Some(window_glow.clone()),
                    _ => None,
                };
                let has_glow = glow.is_some();
                let handle = standard_materials.add(StandardMaterial {
                    base_color_texture: Some(diffuse.clone()),
                    normal_map_texture: Some(normal.clone()),
                    metallic_roughness_texture: Some(mask.clone()),
                    metallic: 1.0,
                    emissive_texture: glow,
                    perceptual_roughness: 1.0,
                    ..default()
                });
                if has_glow {
                    glowing_facades.push(handle.clone());
                }
                textured_facades.push(handle);
            }
        }
        let textured_roofs = roof_textures
            .into_iter()
            .map(|(diffuse, normal, mask)| {
                standard_materials.add(StandardMaterial {
                    base_color_texture: Some(diffuse),
                    normal_map_texture: Some(normal),
                    metallic_roughness_texture: Some(mask),
                    metallic: 1.0,
                    perceptual_roughness: 1.0,
                    ..default()
                })
            })
            .collect();
        let textured_roads = road_textures
            .into_iter()
            .enumerate()
            .map(|(index, (diffuse, normal, mask))| {
                standard_materials.add(StandardMaterial {
                    base_color_texture: Some(diffuse),
                    normal_map_texture: Some(normal),
                    metallic_roughness_texture: Some(mask),
                    metallic: 1.0,
                    perceptual_roughness: 1.0,
                    alpha_mode: if matches!(index, 5 | 6 | 9 | 10) {
                        bevy::prelude::AlphaMode::Blend
                    } else {
                        bevy::prelude::AlphaMode::Opaque
                    },
                    cull_mode: None,
                    ..default()
                })
            })
            .collect();

        let roof_color = Color::linear_rgb(0.3, 0.3, 0.2);
        let roof = standard_materials.add(StandardMaterial {
            base_color: roof_color,
            depth_bias: 0.,
            reflectance: 0.5,
            perceptual_roughness: 0.75,
            ..default()
        });

        let mut roofs: HashMap<BuildingClass, Handle<StandardMaterial>> = HashMap::new();
        for building_class in BuildingClass::iter() {
            let color = Color::from(&building_class);
            let (reflectance, roughness) = building_class.to_material_params();
            let roof_color_handle = standard_materials.add(StandardMaterial {
                base_color: color,
                depth_bias: 0.,
                reflectance,
                perceptual_roughness: roughness,
                ..default()
            });
            roofs
                .entry(building_class)
                .or_insert_with_key(|_key| roof_color_handle);
        }

        let mut walls: HashMap<BuildingClass, Handle<StandardMaterial>> = HashMap::new();
        for building_class in BuildingClass::iter() {
            let color = Color::from(&building_class);
            let (reflectance, roughness) = building_class.to_material_params();
            let wall_color_handle = standard_materials.add(StandardMaterial {
                base_color: color,
                depth_bias: 0.,
                reflectance,
                perceptual_roughness: roughness,
                ..default()
            });
            walls
                .entry(building_class)
                .or_insert_with_key(|_key| wall_color_handle);
        }

        let unknown_building_color = Color::linear_rgb(0.3, 0.3, 0.3);
        let unknown_building = standard_materials.add(StandardMaterial {
            base_color: unknown_building_color,
            depth_bias: 0.,
            reflectance: 0.5,
            perceptual_roughness: 0.7,
            ..default()
        });

        let unknown_building_roof_color = Color::WHITE;
        let unknown_building_roof = standard_materials.add(StandardMaterial {
            base_color: unknown_building_roof_color,
            depth_bias: 0.,
            reflectance: 0.5,
            perceptual_roughness: 0.7,
            ..default()
        });

        Self {
            textures,
            textured_facades,
            textured_roofs,
            textured_roads,
            glowing_facades,
            windows: standard_materials.add(StandardMaterial {
                base_color: Color::WHITE,
                emissive: LinearRgba::rgb(8.0, 4.5, 1.5),
                cull_mode: None,
                ..default()
            }),
            roof,
            roofs,
            walls,
            unknown_building,
            unknown_building_roof,
            lights: (vec![
                (
                    LightColor::White,
                    standard_materials.add(StandardMaterial {
                        base_color: Color::WHITE,
                        depth_bias: 0.,
                        reflectance: 0.5,
                        perceptual_roughness: 0.7,
                        emissive: LinearRgba::rgb(100.0, 100.0, 100.0),
                        ..default()
                    }),
                ),
                (
                    LightColor::Yellow,
                    standard_materials.add(StandardMaterial {
                        base_color: Color::WHITE,
                        depth_bias: 0.,
                        reflectance: 0.5,
                        perceptual_roughness: 0.7,
                        emissive: LinearRgba::rgb(100.0, 100.0, 10.0),
                        ..default()
                    }),
                ),
                (
                    LightColor::Orange,
                    standard_materials.add(StandardMaterial {
                        base_color: Color::WHITE,
                        depth_bias: 0.,
                        reflectance: 0.5,
                        perceptual_roughness: 0.7,
                        emissive: LinearRgba::rgb(223., 113., 48.),
                        ..default()
                    }),
                ),
                (
                    LightColor::Red,
                    standard_materials.add(StandardMaterial {
                        base_color: Color::WHITE,
                        depth_bias: 0.,
                        reflectance: 0.5,
                        perceptual_roughness: 0.7,
                        emissive: LinearRgba::rgb(255., 0., 0.),
                        ..default()
                    }),
                ),
                (
                    LightColor::Blue,
                    standard_materials.add(StandardMaterial {
                        base_color: Color::WHITE,
                        depth_bias: 0.,
                        reflectance: 0.5,
                        perceptual_roughness: 0.7,
                        emissive: LinearRgba::rgb(10.0, 10.0, 100.0),
                        ..default()
                    }),
                ),
                (
                    LightColor::Green,
                    standard_materials.add(StandardMaterial {
                        base_color: Color::WHITE,
                        depth_bias: 0.,
                        reflectance: 0.5,
                        perceptual_roughness: 0.7,
                        emissive: LinearRgba::rgb(0., 255., 0.),
                        ..default()
                    }),
                ),
            ])
            .into_iter()
            .chain(
                [
                    (LightColor::Motorway, LinearRgba::rgb(7.0, 4.5, 2.5)),
                    (LightColor::Arterial, LinearRgba::rgb(5.5, 3.0, 1.2)),
                    (LightColor::Local, LinearRgba::rgb(3.5, 1.4, 0.35)),
                    (LightColor::Settlement, LinearRgba::rgb(400.0, 180.0, 55.0)),
                    (LightColor::Rail, LinearRgba::rgb(2.5, 3.0, 4.0)),
                    (LightColor::RunwayCenter, LinearRgba::rgb(8.0, 8.5, 9.0)),
                    (LightColor::RunwayEdge, LinearRgba::rgb(6.0, 6.5, 7.0)),
                    (LightColor::Approach, LinearRgba::rgb(10.0, 9.5, 8.5)),
                    (LightColor::TaxiwayCenter, LinearRgba::rgb(0.15, 12.0, 0.7)),
                    (LightColor::TaxiwayEdge, LinearRgba::rgb(0.1, 1.0, 12.0)),
                    (LightColor::Jetway, LinearRgba::rgb(4.5, 4.0, 3.0)),
                    (LightColor::Threshold, LinearRgba::rgb(0.2, 8.0, 0.6)),
                    (LightColor::ApproachRed, LinearRgba::rgb(8.0, 0.2, 0.1)),
                    (LightColor::Apron, LinearRgba::rgb(18.0, 16.0, 12.0)),
                ]
                .into_iter()
                .map(|(color, emissive)| {
                    (
                        color,
                        standard_materials.add(StandardMaterial {
                            base_color: Color::BLACK,
                            emissive,
                            ..default()
                        }),
                    )
                }),
            )
            .collect(),
        }
    }
}

/// Shared mesh handles for map rendering.  Analogous to [`MapMaterialHandle`]
/// but for [`Mesh`] assets that are reused across chunks.
#[derive(Resource)]
pub struct MapMeshHandle {
    /// A single thin cuboid used for every street-light instance.
    pub light: Handle<Mesh>,
}

impl FromWorld for MapMeshHandle {
    fn from_world(world: &mut World) -> Self {
        let mut meshes = world.resource_mut::<Assets<Mesh>>();
        let light = meshes.add(Cuboid::from_size(Vec3::new(0.003, 5.0, 0.003)));
        Self { light }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tag::Tag;

    #[test]
    fn building_material_tags_and_fallbacks_select_textures() {
        let tags = vec![
            Tag {
                key: "building:material".into(),
                val: "brick".into(),
            },
            Tag {
                key: "roof:material".into(),
                val: "tiles".into(),
            },
            Tag {
                key: "building:windows".into(),
                val: "no".into(),
            },
        ];
        assert_eq!(building_textures(&tags, 100.0, 7), (3, 4, 4, false));
        assert_eq!(building_textures(&[], 10.0, 3), (1, 2, 3, true));
        assert_eq!(building_textures(&[], 50.0, 0), (0, 0, 0, true));
        assert_eq!(building_textures(&[], 50.0, 1), (1, 2, 1, true));
        assert_eq!(roof_texture_scale(4), Some(3.0));
        assert_eq!(roof_texture_scale(0), None);
    }

    #[test]
    fn roads_select_surface_and_railway_textures() {
        let tag = |key: &str, val: &str| Tag {
            key: key.into(),
            val: val.into(),
        };
        assert_eq!(road_texture(&[tag("class", "primary")]), 0);
        assert_eq!(road_texture(&[tag("class", "minor")]), 1);
        assert_eq!(
            road_texture(&[tag("class", "primary"), tag("surface", "concrete")]),
            2
        );
        assert_eq!(
            road_texture(&[tag("class", "minor"), tag("surface", "wood")]),
            4
        );
        assert_eq!(
            road_texture(&[tag("class", "rail"), tag("surface", "wood")]),
            7
        );
        assert_eq!(
            road_texture(&[tag("class", "path"), tag("subclass", "cycleway")]),
            11
        );
        assert_eq!(road_texture(&[tag("class", "path")]), 12);
    }
}
