use core::f32::consts::PI;

use bevy::anti_alias::taa::TemporalAntiAliasing;
use bevy::camera::Exposure;
use bevy::camera::Hdr;
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::dev_tools::infinite_grid::InfiniteGrid;
use bevy::light::Atmosphere;
use bevy::light::atmosphere::ScatteringMedium;
use bevy::light::light_consts::lux;
use bevy::light::{
    AtmosphereEnvironmentMapLight, CascadeShadowConfigBuilder, VolumetricFog, VolumetricLight,
};
use bevy::pbr::AtmosphereSettings;
use bevy::post_process::bloom::Bloom;
use bevy::prelude::*;

use bevy::pbr::ScreenSpaceReflections;
use bevy_where_was_i::WhereWasI;

pub fn setup_lighting_for_open_world(
    mut commands: Commands,
    mut scattering_mediums: ResMut<Assets<ScatteringMedium>>,
) {
    commands.spawn(InfiniteGrid);
    commands.spawn(Atmosphere::earth(
        scattering_mediums.add(ScatteringMedium::default()),
    ));

    commands.spawn((
        DirectionalLight {
            shadow_maps_enabled: true,
            illuminance: lux::RAW_SUNLIGHT,
            ..default()
        },
        Transform::from_xyz(0.0, 0.2, 1.0).looking_at(Vec3::ZERO, Vec3::Y),
        WhereWasI::from_name("sun_light"),
        VolumetricLight,
        (CascadeShadowConfigBuilder {
            minimum_distance: 1.0,
            maximum_distance: 1e5,
            first_cascade_far_bound: 1.5,
            ..Default::default()
        })
        .build(),
    ));
}

pub fn get_camera_bundle_for_open_world() -> impl Bundle {
    (
        Camera3d::default(),
        Transform::from_xyz(-2.4, 0.04, 0.0).looking_at(Vec3::Y * 0.1, Vec3::Y),
        AtmosphereSettings::default(),
        Exposure { ev100: 13.0 },
        Tonemapping::AcesFitted,
        Hdr,
        Bloom::NATURAL,
        AtmosphereEnvironmentMapLight::default(),
        VolumetricFog::default(),
        Msaa::Off,
        TemporalAntiAliasing::default(),
        ScreenSpaceReflections {
            min_perceptual_roughness: 0.0..0.05,
            ..default()
        },
        DistanceFog {
            color: Color::srgba(0.35, 0.48, 0.5, 1.0),
            directional_light_color: Color::NONE,
            directional_light_exponent: 40.0,
            falloff: FogFalloff::from_visibility_colors(
                6e4,
                Color::srgb(0.35, 0.5, 0.5),
                Color::srgb(0.8, 0.844, 1.0),
            ),
        },
    )
}

pub fn rotate_sun(
    mut suns: Query<&mut Transform, With<DirectionalLight>>,
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
) {
    let mut sun_vert_rot_factor = 0.0;
    let mut sun_hor_rot_factor = 0.0;

    if keys.pressed(KeyCode::KeyH) {
        sun_vert_rot_factor -= 0.1;
    }
    if keys.pressed(KeyCode::KeyJ) {
        sun_vert_rot_factor += 0.1;
    }
    if keys.pressed(KeyCode::KeyK) {
        sun_hor_rot_factor -= 0.2;
    }
    if keys.pressed(KeyCode::KeyL) {
        sun_hor_rot_factor += 0.2;
    }

    suns.iter_mut().for_each(|mut tf| {
        tf.rotate_x(time.delta_secs() * PI * sun_vert_rot_factor);
        tf.rotate_y(time.delta_secs() * PI * sun_hor_rot_factor)
    });
}
