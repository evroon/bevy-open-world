use core::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use std::{env, path::PathBuf, process, sync::Arc};

use bevy::{
    DefaultPlugins,
    asset::{AssetMetaCheck, LoadState},
    camera::{Hdr, ScalingMode},
    core_pipeline::tonemapping::Tonemapping,
    light::{
        Atmosphere, AtmosphereEnvironmentMapLight, CascadeShadowConfigBuilder,
        DirectionalLightShadowMap, atmosphere::ScatteringMedium,
    },
    pbr::{AtmosphereSettings, DefaultOpaqueRendererMethod, ScreenSpaceReflections},
    post_process::bloom::Bloom,
    prelude::*,
    render::{
        RenderPlugin,
        view::{
            NoIndirectDrawing,
            screenshot::{Screenshot, ScreenshotCaptured},
        },
    },
    time::TimeUpdateStrategy,
};
use bevy_adsb::history::{HistoricalTracks, HistoryDisplay, HistoryPlugin};
use bevy_egui::EguiPlugin;
use bevy_osm::{
    OSMPlugin, RootTileRadius, RootTileZoom,
    chunk::{Chunk, LAT_LON_TO_METERS_CONVERSION},
    config::OSMConfig,
    load_data::{ComputeVectorTile, OSMBuilding},
    location::Location,
    material::MapMaterialHandle,
    traffic::TrafficLighting,
};
use bevy_terrain::quadtree::{ChunkLoaded, QuadTreeNodeComponent};

#[path = "osm_screenshot/video.rs"]
mod video;

const SCREENSHOT_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Clone, Copy)]
enum Scene {
    Osm,
    Simple,
}

struct Options {
    scene: Scene,
    location: Location,
    output: PathBuf,
    settle_time: Duration,
    night: bool,
    adsb_csv: Option<PathBuf>,
    traffic_closeup: bool,
    traffic_far: bool,
    traffic_showcase: bool,
    video_frames: Option<PathBuf>,
    video_seconds: u32,
}

#[derive(Resource)]
struct NightMode(bool);

#[derive(Resource)]
struct TrafficCloseup {
    enabled: bool,
    far: bool,
    showcase: bool,
    focused: Option<Entity>,
}

#[derive(Resource)]
struct ScreenshotOptions {
    output: PathBuf,
    settle_time: Duration,
    elapsed: Duration,
    settled: Duration,
    since_capture: Duration,
    requested: bool,
    failed: Arc<AtomicBool>,
}

fn main() {
    let options = match parse_args() {
        Ok(options) => options,
        Err(error) => {
            eprintln!("{error}");
            process::exit(2);
        }
    };

    let Options {
        scene,
        location,
        output,
        settle_time,
        night,
        adsb_csv,
        traffic_closeup,
        traffic_far,
        traffic_showcase,
        video_frames,
        video_seconds,
    } = options;
    let failed = Arc::new(AtomicBool::new(false));
    let video_completed = Arc::new(AtomicBool::new(false));
    let video_requested = video_frames.is_some();
    let mut app = App::new();
    if let Some(directory) = video_frames {
        let video = video::VideoCapture::new(
            directory,
            video_seconds,
            video_completed.clone(),
        )
        .unwrap_or_else(|error| {
            eprintln!("{error}");
            process::exit(1);
        });
        app.insert_resource(video);
    }
    app.insert_resource(NightMode(night));
    app.insert_resource(TrafficCloseup {
        enabled: traffic_closeup,
        far: traffic_far,
        showcase: traffic_showcase,
        focused: None,
    });
    if night {
        app.insert_resource(TrafficLighting::Night);
    } else if location == Location::LondonCityAirport {
        app.insert_resource(TrafficLighting::Twilight);
    }
    if location == Location::Europe {
        app.insert_resource(RootTileRadius(3))
            .insert_resource(RootTileZoom(4));
    } else if matches!(location, Location::RioDeJaneiro | Location::Florence) {
        app.insert_resource(RootTileRadius(1));
    }
    if let Some(path) = adsb_csv {
        let tracks = HistoricalTracks::from_csv(&path).unwrap_or_else(|error| {
            eprintln!("Could not load {}: {error}", path.display());
            process::exit(1);
        });
        let current_time = tracks
            .0
            .iter()
            .flatten()
            .map(|point| point.time)
            .fold(f64::NEG_INFINITY, f64::max);
        if location == Location::London {
            app.insert_resource(RootTileRadius(2));
        }
        app.insert_resource(HistoryDisplay {
            origin: location.get_world_center(),
            units_per_degree: LAT_LON_TO_METERS_CONVERSION,
            current_time,
            altitude_scale: 1.0,
            trail_opacity: if location == Location::London {
                0.0015
            } else {
                0.003
            },
            trail_seconds: None,
            bounds: Rect::from_center_size(Vec2::ZERO, Vec2::splat(1.0)),
        })
        .insert_resource(tracks)
        .add_plugins(HistoryPlugin);
    }
    if night {
        app.insert_resource(GlobalAmbientLight {
            color: Color::WHITE,
            brightness: 50.0,
            ..default()
        })
        .insert_resource(ClearColor(Color::srgb(0.005, 0.008, 0.02)));
    }
    app.insert_resource(ScreenshotOptions {
        output,
        settle_time,
        elapsed: Duration::ZERO,
        settled: Duration::ZERO,
        since_capture: Duration::ZERO,
        requested: false,
        failed: failed.clone(),
    })
    .add_plugins(
        DefaultPlugins
            .set(RenderPlugin {
                synchronous_pipeline_compilation: true,
                ..default()
            })
            .set(AssetPlugin {
                meta_check: AssetMetaCheck::Never,
                file_path: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("assets")
                    .to_string_lossy()
                    .into_owned(),
                ..default()
            })
            .set(WindowPlugin {
                primary_window: Some(Window {
                    title: "Bevy OpenStreetMap screenshot".into(),
                    resolution: if matches!(scene, Scene::Osm) {
                        (2560, 1440).into()
                    } else {
                        (1280, 720).into()
                    },
                    ..default()
                }),
                ..default()
            }),
    );

    if video_requested {
        video::configure_render(&mut app);
    }

    match scene {
        Scene::Osm => {
            app.insert_resource(DefaultOpaqueRendererMethod::deferred());
            app.insert_resource(OSMConfig {
                textured_buildings: true,
                textured_surfaces: true,
                buildings_visible: !traffic_closeup || traffic_showcase,
                lights_visible: !traffic_far && (night || location == Location::LondonCityAirport),
                location,
                ui_visible: false,
                strokes_visible: true,
                ..default()
            })
            .add_plugins((OSMPlugin, EguiPlugin::default()));
            app.add_systems(Startup, spawn_camera)
                .add_systems(
                    Update,
                    (
                        focus_traffic_camera,
                        video::pan_camera.after(focus_traffic_camera),
                    ),
                )
                .add_systems(
                    Last,
                    (
                        capture_screenshot,
                        video::capture_frame.after(capture_screenshot),
                    ),
                );
        }
        Scene::Simple => {
            app.add_systems(Startup, (setup_simple_scene, spawn_simple_camera))
                .add_systems(Update, capture_screenshot_without_assets);
        }
    }

    app.run();
    if failed.load(Ordering::Relaxed) {
        process::exit(1);
    }
    if video_requested && !video_completed.load(Ordering::Relaxed) {
        eprintln!("Video capture ended before all frames were saved");
        process::exit(1);
    }
}

fn parse_args() -> Result<Options, String> {
    parse_args_from(env::args().skip(1))
}

fn parse_args_from(args: impl IntoIterator<Item = String>) -> Result<Options, String> {
    let mut scene_name = "osm".to_owned();
    let mut location_name = "monaco".to_owned();
    let mut output = None;
    let mut settle_seconds = 1.0_f64;
    let mut night = false;
    let mut adsb_csv = None;
    let mut traffic_closeup = false;
    let mut traffic_far = false;
    let mut traffic_showcase = false;
    let mut video_frames = None;
    let mut video_seconds = 30;
    let mut video_seconds_given = false;
    let mut args = args.into_iter();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!(
                    "Usage: osm-screenshot [--scene osm|simple] \
                     [--location monaco|amsterdam|schiphol|lax|manhattan|london-city|london|rio|florence|europe|gibraltar] \
                     [--output PATH] [--settle-seconds SECONDS] [--night] \
                     [--adsb-csv PATH] [--traffic-closeup|--traffic-closeup-far|--traffic-showcase] \
                     [--video-frames EMPTY_DIRECTORY] [--video-seconds 1..30]"
                );
                process::exit(0);
            }
            "--scene" => {
                scene_name = args
                    .next()
                    .ok_or_else(|| "--scene requires a value".to_owned())?;
            }
            "--location" => {
                location_name = args
                    .next()
                    .ok_or_else(|| "--location requires a value".to_owned())?;
            }
            "--output" => {
                output = Some(PathBuf::from(
                    args.next()
                        .ok_or_else(|| "--output requires a path".to_owned())?,
                ));
            }
            "--settle-seconds" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--settle-seconds requires a number".to_owned())?;
                settle_seconds = value
                    .parse()
                    .map_err(|_| format!("Invalid wait time: {value}"))?;
                if !settle_seconds.is_finite() || !(0.0..=60.0).contains(&settle_seconds) {
                    return Err("--settle-seconds must be between 0 and 60 seconds".into());
                }
            }
            "--night" => night = true,
            "--traffic-closeup" => traffic_closeup = true,
            "--traffic-closeup-far" => {
                traffic_closeup = true;
                traffic_far = true;
            }
            "--traffic-showcase" => {
                traffic_closeup = true;
                traffic_showcase = true;
            }
            "--adsb-csv" => {
                adsb_csv = Some(PathBuf::from(
                    args.next()
                        .ok_or_else(|| "--adsb-csv requires a path".to_owned())?,
                ));
            }
            "--video-frames" => {
                video_frames =
                    Some(PathBuf::from(args.next().ok_or_else(|| {
                        "--video-frames requires a directory".to_owned()
                    })?));
            }
            "--video-seconds" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--video-seconds requires a number".to_owned())?;
                video_seconds = value
                    .parse()
                    .map_err(|_| format!("Invalid video duration: {value}"))?;
                if !(1..=30).contains(&video_seconds) {
                    return Err("--video-seconds must be between 1 and 30".into());
                }
                video_seconds_given = true;
            }
            _ => return Err(format!("Unknown argument: {arg}")),
        }
    }

    let scene = match scene_name.as_str() {
        "osm" => Scene::Osm,
        "simple" => Scene::Simple,
        _ => return Err(format!("Unsupported scene: {scene_name}")),
    };
    if night && !matches!(scene, Scene::Osm) {
        return Err("--night can only be used with the osm scene".into());
    }
    if traffic_closeup && !matches!(scene, Scene::Osm) {
        return Err("--traffic-closeup requires an osm scene".into());
    }
    if traffic_showcase && traffic_far {
        return Err("--traffic-showcase cannot be combined with --traffic-closeup-far".into());
    }
    let location = match location_name.as_str() {
        "monaco" => Location::Monaco,
        "amsterdam" => Location::Amsterdam,
        "schiphol" => Location::Schiphol,
        "lax" => Location::LosAngeles,
        "manhattan" => Location::NewYork,
        "london-city" => Location::LondonCityAirport,
        "london" => Location::London,
        "rio" => Location::RioDeJaneiro,
        "florence" => Location::Florence,
        "gibraltar" => Location::Gibraltar,
        "europe" => Location::Europe,
        _ => return Err(format!("Unsupported location: {location_name}")),
    };
    if adsb_csv.is_some() && !matches!(scene, Scene::Osm) {
        return Err("--adsb-csv requires an osm scene".into());
    }
    if video_frames.is_some() && !matches!(scene, Scene::Osm) {
        return Err("--video-frames requires an osm scene".into());
    }
    if video_seconds_given && video_frames.is_none() {
        return Err("--video-seconds requires --video-frames".into());
    }
    let output = output.unwrap_or_else(|| match scene {
        Scene::Osm => {
            let suffix = if night { "-night" } else { "" };
            PathBuf::from(format!(".github/screenshots/{location_name}{suffix}.jpg"))
        }
        Scene::Simple => PathBuf::from(".github/screenshots/simple-scene.png"),
    });
    if !matches!(
        output.extension().and_then(|extension| extension.to_str()),
        Some("png" | "jpg" | "jpeg")
    ) {
        return Err("Screenshot output must use the .png, .jpg, or .jpeg extension".into());
    }
    if let Some(parent) = output.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("Could not create output directory: {error}"))?;
    }
    if let Some(directory) = &video_frames {
        std::fs::create_dir_all(directory)
            .map_err(|error| format!("Could not create video frame directory: {error}"))?;
        if std::fs::read_dir(directory)
            .map_err(|error| format!("Could not read video frame directory: {error}"))?
            .next()
            .is_some()
        {
            return Err("Video frame directory must be empty".into());
        }
    }

    Ok(Options {
        scene,
        location,
        output,
        settle_time: Duration::from_secs_f64(settle_seconds),
        night,
        adsb_csv,
        traffic_closeup,
        traffic_far,
        traffic_showcase,
        video_frames,
        video_seconds,
    })
}

fn setup_simple_scene(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.insert_resource(ClearColor(Color::srgb(0.76, 0.83, 0.88)));

    let ground = materials.add(Color::srgb(0.19, 0.36, 0.30));
    commands.spawn((
        Mesh3d(meshes.add(Cuboid::new(22.0, 0.2, 22.0))),
        MeshMaterial3d(ground),
        Transform::from_xyz(0.0, -0.1, 0.0),
    ));

    let road = materials.add(Color::srgb(0.16, 0.18, 0.21));
    for (position, size) in [
        (Vec3::new(0.0, 0.02, 0.0), Vec3::new(22.0, 0.04, 1.4)),
        (Vec3::new(0.0, 0.02, 0.0), Vec3::new(1.4, 0.04, 22.0)),
    ] {
        commands.spawn((
            Mesh3d(meshes.add(Cuboid::new(size.x, size.y, size.z))),
            MeshMaterial3d(road.clone()),
            Transform::from_translation(position),
        ));
    }

    let buildings = [
        (
            Vec3::new(-5.0, 1.2, -5.0),
            Vec3::new(3.0, 2.4, 3.0),
            Color::srgb(0.80, 0.42, 0.29),
        ),
        (
            Vec3::new(5.0, 1.8, -5.0),
            Vec3::new(3.4, 3.6, 3.0),
            Color::srgb(0.88, 0.72, 0.43),
        ),
        (
            Vec3::new(-5.0, 0.9, 5.0),
            Vec3::new(3.2, 1.8, 3.4),
            Color::srgb(0.74, 0.75, 0.66),
        ),
        (
            Vec3::new(5.0, 1.4, 5.0),
            Vec3::new(3.0, 2.8, 3.0),
            Color::srgb(0.69, 0.49, 0.38),
        ),
    ];
    for (position, size, color) in buildings {
        commands.spawn((
            Mesh3d(meshes.add(Cuboid::new(size.x, size.y, size.z))),
            MeshMaterial3d(materials.add(color)),
            Transform::from_translation(position),
        ));
    }

    commands.spawn((
        DirectionalLight {
            shadow_maps_enabled: false,
            illuminance: 8_000.0,
            ..default()
        },
        Transform::from_xyz(-4.0, 12.0, 8.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
}

fn spawn_simple_camera(mut commands: Commands) {
    commands.spawn((
        Camera3d::default(),
        Transform::from_xyz(18.0, 22.0, 25.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
}

fn focus_traffic_camera(
    mut closeup: ResMut<TrafficCloseup>,
    mut focused: Local<Option<Entity>>,
    vehicles: Query<(Entity, &GlobalTransform), With<bevy_osm::traffic::TrafficVehicle>>,
    mut cameras: Query<&mut Transform, With<Camera3d>>,
    mut time: ResMut<Time<Virtual>>,
    video: Option<Res<video::VideoCapture>>,
) {
    if !closeup.enabled || video.is_some_and(|video| video.started()) {
        return;
    }
    let Some((entity, vehicle)) = focused
        .and_then(|entity| vehicles.get(entity).ok())
        .or_else(|| {
            let candidates: Vec<_> = vehicles
                .iter()
                .filter(|(_, transform)| transform.translation() != Vec3::ZERO)
                .collect();
            candidates.iter().copied().max_by(|(_, a), (_, b)| {
                let nearby = |transform: &GlobalTransform| {
                    candidates
                        .iter()
                        .filter(|(_, other)| {
                            transform
                                .translation()
                                .xz()
                                .distance_squared(other.translation().xz())
                                < 30.0_f32.powi(2)
                        })
                        .count()
                };
                let density = if closeup.showcase {
                    nearby(a).cmp(&nearby(b))
                } else {
                    core::cmp::Ordering::Equal
                };
                density.then_with(|| {
                    b.translation()
                        .xz()
                        .length_squared()
                        .total_cmp(&a.translation().xz().length_squared())
                })
            })
        })
    else {
        closeup.focused = None;
        time.unpause();
        return;
    };
    let target = vehicle.translation();
    for mut camera in &mut cameras {
        let offset = if closeup.far {
            Vec3::new(0.0, 14_900.0, 100.0)
        } else if closeup.showcase {
            Vec3::new(15.0, 120.0, 35.0)
        } else {
            Vec3::new(15.0, 100.0, 75.0)
        };
        *camera = Transform::from_translation(target + vehicle.rotation() * offset)
            .looking_at(target, Vec3::Y);
    }
    time.pause();
    *focused = Some(entity);
    closeup.focused = Some(entity);
}

fn spawn_camera(
    mut commands: Commands,
    config: Res<OSMConfig>,
    night: Res<NightMode>,
    closeup: Res<TrafficCloseup>,
    mut history: Option<ResMut<HistoryDisplay>>,
    mut scattering_mediums: ResMut<Assets<ScatteringMedium>>,
) {
    let overview = |viewport_height| {
        Projection::Orthographic(OrthographicProjection {
            scaling_mode: ScalingMode::FixedVertical { viewport_height },
            far: if viewport_height > 100_000.0 {
                1_000_000.0
            } else {
                100_000.0
            },
            ..OrthographicProjection::default_3d()
        })
    };
    let (target, offset, projection) = if closeup.enabled {
        (
            Vec3::ZERO,
            Vec3::new(0.0, 100.0, 100.0),
            overview(if closeup.far {
                2_000.0
            } else if closeup.showcase {
                70.0
            } else {
                40.0
            }),
        )
    } else {
        match config.location {
            Location::London if history.is_some() => (
                Vec3::ZERO,
                Vec3::new(0.0, 180_000.0, 1.0),
                overview(160_000.0),
            ),
            Location::Europe => (
                Vec3::ZERO,
                Vec3::new(0.0, 7_000_000.0, 1_000.0),
                Projection::Orthographic(OrthographicProjection {
                    scaling_mode: ScalingMode::FixedVertical {
                        viewport_height: 6_000_000.0,
                    },
                    far: 20_000_000.0,
                    ..OrthographicProjection::default_3d()
                }),
            ),
            Location::Amsterdam => (
                Vec3::new(-400.0, 0.0, 0.0),
                Vec3::new(0.0, 1_100.0, 650.0),
                overview(3_600.0),
            ),
            Location::Schiphol => (
                // Center on the runway complex, west of the passenger terminals.
                Vec3::new(-2_000.0, 0.0, -950.0),
                Vec3::new(0.0, 2_250.0, 650.0),
                overview(11_500.0),
            ),
            Location::LosAngeles => (
                Vec3::ZERO,
                Vec3::new(0.0, 1_500.0, 350.0),
                overview(1_750.0),
            ),
            Location::Monaco => (
                Vec3::ZERO,
                Vec3::new(0.0, 2_300.0, 2_300.0),
                overview(3_200.0),
            ),
            Location::NewYork => (
                Vec3::new(-1_500.0, 170.0, -250.0),
                Vec3::new(140.0, 35.0, 1_750.0),
                Projection::Perspective(PerspectiveProjection {
                    far: 100_000.0,
                    ..default()
                }),
            ),
            Location::LondonCityAirport => london_city_view(),
            Location::RioDeJaneiro => (
                Vec3::new(-700.0, 0.0, -800.0),
                Vec3::new(4_200.0, 4_500.0, 6_000.0),
                overview(7_500.0),
            ),
            Location::Florence => (
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(900.0, 105.0, 1_100.0),
                Projection::Perspective(PerspectiveProjection {
                    far: 100_000.0,
                    ..default()
                }),
            ),
            Location::Gibraltar => gibraltar_view(),
            _ => (
                Vec3::ZERO,
                Vec3::new(0.0, 200.0, 260.0),
                Projection::Perspective(PerspectiveProjection {
                    near: 0.1,
                    far: 100_000.0,
                    ..default()
                }),
            ),
        }
    };
    if let Some(history) = history.as_deref_mut() {
        history.bounds = history_view_bounds(target, offset, &projection);
    }
    let mut camera = commands.spawn((
        Camera3d::default(),
        NoIndirectDrawing,
        Transform::from_translation(target + offset).looking_at(target, Vec3::Y),
        projection,
    ));
    let sunset = config.location == Location::LondonCityAirport;
    camera.insert((
        Hdr,
        Tonemapping::TonyMcMapface,
        Bloom::NATURAL,
        Msaa::Off,
        AtmosphereSettings::default(),
        AtmosphereEnvironmentMapLight::default(),
        ScreenSpaceReflections {
            min_perceptual_roughness: 0.0..0.05,
            ..default()
        },
    ));
    commands.spawn(Atmosphere::earth(
        scattering_mediums.add(ScatteringMedium::earth(256, 256)),
    ));
    commands.insert_resource(DirectionalLightShadowMap { size: 4096 });
    commands.spawn((
        DirectionalLight {
            shadow_maps_enabled: !night.0,
            illuminance: if night.0 { 0.0 } else { 12_000.0 },
            color: if sunset {
                Color::srgb(1.0, 0.62, 0.35)
            } else {
                Color::WHITE
            },
            ..default()
        },
        CascadeShadowConfigBuilder {
            minimum_distance: 0.1,
            first_cascade_far_bound: 1_000.0,
            maximum_distance: 20_000.0,
            ..default()
        }
        .build(),
        if sunset {
            Transform::from_xyz(-10.0, 1.0, -2.0).looking_at(Vec3::ZERO, Vec3::Y)
        } else {
            Transform::from_xyz(-4.0, 7.0, 5.0).looking_at(Vec3::ZERO, Vec3::Y)
        },
    ));
}

fn history_view_bounds(target: Vec3, offset: Vec3, projection: &Projection) -> Rect {
    let camera = Transform::from_translation(target + offset).looking_at(target, Vec3::Y);
    let forward = camera.rotation * -Vec3::Z;
    let right = camera.rotation * Vec3::X;
    let up = camera.rotation * Vec3::Y;
    let aspect = 2560.0 / 1440.0;
    let mut min = camera.translation.xz();
    let mut max = min;
    let (near, far, height, perspective) = match projection {
        Projection::Perspective(p) => (p.near, p.far, (p.fov * 0.5).tan(), true),
        Projection::Orthographic(p) => {
            let height = match p.scaling_mode {
                ScalingMode::FixedVertical { viewport_height } => viewport_height,
                _ => p.area.height(),
            };
            (p.near, p.far, height * 0.5, false)
        }
        Projection::Custom(_) => {
            return Rect::from_center_size(target.xz(), Vec2::splat(offset.length() * 4.0));
        }
    };
    for depth in [near, far] {
        let half_height = if perspective { height * depth } else { height };
        for x in [-1.0, 1.0] {
            for y in [-1.0, 1.0] {
                let point = (camera.translation
                    + forward * depth
                    + right * (x * half_height * aspect)
                    + up * (y * half_height))
                    .xz();
                min = min.min(point);
                max = max.max(point);
            }
        }
    }
    Rect::from_corners(min, max)
}

fn gibraltar_view() -> (Vec3, Vec3, Projection) {
    let perspective = PerspectiveProjection {
        far: 100_000.0,
        ..default()
    };
    let horizontal = Vec3::new(-1_100.0, 0.0, -1_600.0);
    let offset = horizontal + Vec3::Y * horizontal.length() * (perspective.fov * 0.5).tan() / 3.0;
    (
        Vec3::new(0.0, 220.0 - offset.y, 0.0),
        offset,
        Projection::Perspective(perspective),
    )
}

fn london_city_view() -> (Vec3, Vec3, Projection) {
    let perspective = PerspectiveProjection {
        far: 100_000.0,
        ..default()
    };
    let horizontal = Vec3::new(1_000.0, 0.0, 180.0);
    let offset = horizontal + Vec3::Y * horizontal.length() * (perspective.fov * 0.5).tan() / 3.0;
    (
        Vec3::new(-350.0, 105.0 - offset.y, -180.0),
        offset,
        Projection::Perspective(perspective),
    )
}

type TrafficCaptureInfo<'w, 's> = (
    Res<'w, TrafficCloseup>,
    Query<'w, 's, (), With<bevy_osm::traffic::TrafficVehicle>>,
    Option<Res<'w, video::VideoCapture>>,
);

#[allow(clippy::too_many_arguments)]
fn capture_screenshot(
    time: Res<Time<Real>>,
    mut options: ResMut<ScreenshotOptions>,
    mut commands: Commands,
    mut app_exit: MessageWriter<AppExit>,
    loading_chunks: Query<(), (With<Chunk>, Without<ChunkLoaded>)>,
    chunks: Query<&Chunk, Without<ChunkLoaded>>,
    loaded_chunks: Query<(), (With<Chunk>, With<ChunkLoaded>)>,
    vector_tasks: Query<(), With<ComputeVectorTile>>,
    pending_chunks: Query<(), (With<QuadTreeNodeComponent>, Without<Chunk>)>,
    building_meshes: Query<(), With<OSMBuilding>>,
    config: Res<OSMConfig>,
    map_materials: Res<MapMaterialHandle>,
    materials: Res<Assets<StandardMaterial>>,
    asset_server: Res<AssetServer>,
    history: Option<Res<HistoryDisplay>>,
    traffic_info: TrafficCaptureInfo,
) {
    let (closeup, traffic, video) = traffic_info;
    options.elapsed += time.delta();

    if options.requested {
        if video.is_some_and(|video| video.started()) {
            return;
        }
        wait_for_capture(&time, &mut options, &mut app_exit);
        return;
    }

    for chunk in &chunks {
        for (kind, state) in [
            (
                "elevation",
                asset_server.get_load_state(chunk.elevation.id()),
            ),
            ("raster", asset_server.get_load_state(chunk.raster.id())),
            ("vector", asset_server.get_load_state(chunk.vector.id())),
        ] {
            if let Some(LoadState::Failed(error)) = state {
                eprintln!(
                    "Failed to load {kind} for chunk {}/{}/{}: {error}",
                    chunk.z, chunk.x, chunk.y
                );
                options.failed.store(true, Ordering::Relaxed);
                app_exit.write(AppExit::error());
                return;
            }
        }
    }

    let material_ready = |handle: &Handle<StandardMaterial>| {
        materials.get(handle).is_some_and(|material| {
            [
                &material.base_color_texture,
                &material.normal_map_texture,
                &material.metallic_roughness_texture,
            ]
            .into_iter()
            .all(|texture| {
                texture
                    .as_ref()
                    .is_some_and(|texture| asset_server.is_loaded_with_dependencies(texture))
            }) && material
                .emissive_texture
                .as_ref()
                .is_none_or(|texture| asset_server.is_loaded_with_dependencies(texture))
        })
    };
    let texture_ready = (!config.textured_buildings
        || map_materials
            .textured_facades
            .iter()
            .chain(&map_materials.textured_roofs)
            .all(material_ready))
        && (!config.textured_surfaces || map_materials.textured_roads.iter().all(material_ready));
    let ready = texture_ready
        && !loaded_chunks.is_empty()
        && loading_chunks.is_empty()
        && vector_tasks.is_empty()
        && pending_chunks.is_empty()
        && (!closeup.enabled
            || closeup
                .focused
                .is_some_and(|entity| traffic.contains(entity)))
        && (history.is_some()
            || closeup.far
            || config.location == Location::Europe
            || !building_meshes.is_empty());
    if ready {
        options.settled += time.delta();
    } else {
        options.settled = Duration::ZERO;
    }

    if ready && options.settled >= options.settle_time {
        eprintln!(
            "Capturing OSM scene with {} building meshes",
            building_meshes.iter().count()
        );

        commands
            .spawn(Screenshot::primary_window())
            .observe(save_screenshot);
        options.requested = true;
    } else if options.elapsed >= SCREENSHOT_TIMEOUT {
        eprintln!(
            "Timed out waiting for OpenStreetMap scene: {} loaded chunks, {} loading chunks, \
             {} pending chunks, {} vector tasks, {} building meshes, texture ready: {}, \
             traffic focused: {}",
            loaded_chunks.iter().count(),
            loading_chunks.iter().count(),
            pending_chunks.iter().count(),
            vector_tasks.iter().count(),
            building_meshes.iter().count(),
            texture_ready,
            !closeup.enabled || closeup.focused.is_some(),
        );
        options.failed.store(true, Ordering::Relaxed);
        app_exit.write(AppExit::error());
    }
}

fn wait_for_capture(
    time: &Time<Real>,
    options: &mut ScreenshotOptions,
    app_exit: &mut MessageWriter<AppExit>,
) {
    options.since_capture += time.delta();
    if options.since_capture >= SCREENSHOT_TIMEOUT {
        eprintln!("Timed out waiting for screenshot readback");
        options.failed.store(true, Ordering::Relaxed);
        app_exit.write(AppExit::error());
    }
}

fn save_screenshot(
    capture: On<ScreenshotCaptured>,
    options: Res<ScreenshotOptions>,
    mut app_exit: MessageWriter<AppExit>,
    mut video: Option<ResMut<video::VideoCapture>>,
    mut time: ResMut<Time<Virtual>>,
    mut strategy: ResMut<TimeUpdateStrategy>,
    mut history: Option<ResMut<HistoryDisplay>>,
) {
    let result = capture
        .image
        .clone()
        .try_into_dynamic()
        .map_err(|error| error.to_string())
        .and_then(|image| {
            image
                .to_rgb8()
                .save(&options.output)
                .map_err(|error| error.to_string())
        });
    match result {
        Ok(()) => {
            eprintln!("Screenshot saved to {}", options.output.display());
            if let Some(video) = video.as_deref_mut() {
                video.start(&mut time, &mut strategy, history.as_deref_mut());
            } else {
                app_exit.write(AppExit::Success);
            }
        }
        Err(error) => {
            eprintln!("Could not save {}: {error}", options.output.display());
            options.failed.store(true, Ordering::Relaxed);
            app_exit.write(AppExit::error());
        }
    }
}

fn capture_screenshot_without_assets(
    time: Res<Time<Real>>,
    mut options: ResMut<ScreenshotOptions>,
    mut commands: Commands,
    mut app_exit: MessageWriter<AppExit>,
) {
    options.elapsed += time.delta();

    if options.requested {
        wait_for_capture(&time, &mut options, &mut app_exit);
        return;
    }

    if options.elapsed >= options.settle_time {
        commands
            .spawn(Screenshot::primary_window())
            .observe(save_screenshot);
        options.requested = true;
    } else if options.elapsed >= SCREENSHOT_TIMEOUT {
        eprintln!("Timed out waiting to capture the simple scene");
        options.failed.store(true, Ordering::Relaxed);
        app_exit.write(AppExit::error());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_duration_requires_frames_and_has_a_bounded_range() {
        assert!(parse_args_from(["--video-seconds", "1"].map(str::to_owned)).is_err());
        assert!(parse_args_from(["--video-seconds", "0"].map(str::to_owned)).is_err());
        assert!(parse_args_from(["--video-seconds", "31"].map(str::to_owned)).is_err());
        assert!(
            parse_args_from(["--scene", "simple", "--video-frames", "unused"].map(str::to_owned))
                .is_err()
        );
    }

    #[test]
    fn london_city_view_has_level_horizon_one_third_from_top() {
        let (_, offset, projection) = london_city_view();
        let Projection::Perspective(perspective) = projection else {
            panic!("London City view must use perspective projection");
        };
        let horizontal = offset.xz().length();
        let horizon = 0.5 - offset.y / horizontal / (2.0 * (perspective.fov * 0.5).tan());
        assert!((horizon - 1.0 / 3.0).abs() < 0.0001);
        assert!(offset.x > 0.0 && offset.z > 0.0);
    }

    #[test]
    fn gibraltar_view_includes_horizon() {
        let (_, offset, projection) = gibraltar_view();
        let Projection::Perspective(perspective) = projection else {
            panic!("Gibraltar view must use perspective projection");
        };
        let horizon = 0.5 - offset.y / offset.xz().length() / (2.0 * (perspective.fov * 0.5).tan());
        assert!((horizon - 1.0 / 3.0).abs() < 0.0001);
    }

    #[test]
    fn history_bounds_follow_view_scale_and_target() {
        let projection = Projection::Orthographic(OrthographicProjection {
            scaling_mode: ScalingMode::FixedVertical {
                viewport_height: 1_000.0,
            },
            ..OrthographicProjection::default_3d()
        });
        let bounds = history_view_bounds(
            Vec3::new(500.0, 0.0, -200.0),
            Vec3::new(0.0, 1_000.0, 1.0),
            &projection,
        );
        assert!(bounds.contains(Vec2::new(500.0, -200.0)));
        assert!(bounds.width() >= 1_000.0);
        assert!(bounds.height() >= 1_000.0);
    }

    #[test]
    fn adsb_csv_is_available_for_any_osm_preset() {
        for location in ["monaco", "europe", "gibraltar"] {
            let args = ["--location", location, "--adsb-csv", "tracks.csv"]
                .into_iter()
                .map(str::to_owned);
            assert!(parse_args_from(args).is_ok(), "{location}");
        }
        let args = ["--scene", "simple", "--adsb-csv", "tracks.csv"]
            .into_iter()
            .map(str::to_owned);
        assert!(parse_args_from(args).is_err());
    }

    #[test]
    fn far_traffic_view_enables_closeup_and_requires_osm() {
        let options = parse_args_from(["--traffic-closeup-far"].map(str::to_owned)).unwrap();
        assert!(options.traffic_closeup && options.traffic_far);
        assert!(
            parse_args_from(["--scene", "simple", "--traffic-closeup-far"].map(str::to_owned))
                .is_err()
        );
    }

    #[test]
    fn traffic_showcase_requires_osm_and_cannot_use_far_view() {
        let options = parse_args_from(["--traffic-showcase"].map(str::to_owned)).unwrap();
        assert!(options.traffic_closeup && options.traffic_showcase);
        assert!(
            parse_args_from(["--scene", "simple", "--traffic-showcase"].map(str::to_owned))
                .is_err()
        );
        assert!(
            parse_args_from(["--traffic-showcase", "--traffic-closeup-far"].map(str::to_owned))
                .is_err()
        );
    }
}
