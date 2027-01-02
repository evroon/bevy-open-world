//! Rendering of filtered historical aircraft tracks on a local map.

use std::{
    fs::File,
    io::{self, BufRead, BufReader},
    path::Path,
};

use bevy::{
    asset::RenderAssetUsages, camera::visibility::NoFrustumCulling, mesh::PrimitiveTopology,
    prelude::*,
};

/// One aircraft's ordered positions. Times are Unix seconds and altitude is in feet.
#[derive(Clone, Debug)]
pub struct TrackPoint {
    pub time: f64,
    pub latitude: f32,
    pub longitude: f32,
    pub altitude_ft: f32,
    pub flags: u32,
}

#[derive(Resource)]
pub struct HistoricalTracks(pub Vec<Vec<TrackPoint>>);

impl HistoricalTracks {
    /// Read the uncompressed CSV produced by `scripts/filter_adsblol.py`.
    pub fn from_csv(path: &Path) -> io::Result<Self> {
        let reader = BufReader::new(File::open(path)?);
        let mut lines = reader.lines();
        if lines.next().transpose()?.as_deref()
            != Some("icao,type,timestamp,lat,lon,altitude_ft,flags")
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid ADS-B CSV header",
            ));
        }
        let mut tracks: Vec<Vec<TrackPoint>> = Vec::new();
        let mut previous_icao = String::new();
        for line in lines {
            let line = line?;
            let fields: Vec<_> = line.split(',').collect();
            if fields.len() != 7 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid ADS-B CSV row",
                ));
            }
            let parse = |value: &str| {
                value
                    .parse::<f64>()
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
            };
            let altitude = if fields[5] == "ground" || fields[5].is_empty() {
                0.0
            } else {
                parse(fields[5])? as f32
            };
            let point = TrackPoint {
                time: parse(fields[2])?,
                latitude: parse(fields[3])? as f32,
                longitude: parse(fields[4])? as f32,
                altitude_ft: altitude,
                flags: fields[6]
                    .parse()
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?,
            };
            if previous_icao != fields[0] {
                tracks.push(Vec::new());
                previous_icao = fields[0].to_owned();
            }
            tracks
                .last_mut()
                .expect("track was just created")
                .push(point);
        }
        if tracks.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "empty ADS-B CSV",
            ));
        }
        Ok(Self(tracks))
    }
}

/// Map coordinates use the same degrees-to-world-unit conversion as the OSM map.
#[derive(Clone, PartialEq, Resource)]
pub struct HistoryDisplay {
    pub origin: Vec2,
    pub units_per_degree: Vec2,
    pub current_time: f64,
    pub altitude_scale: f32,
    /// Base trail opacity, independent of fading.
    pub trail_opacity: f32,
    /// `None` retains all history; otherwise trails fade over this many seconds.
    pub trail_seconds: Option<f64>,
    pub bounds: Rect,
}

pub struct HistoryPlugin;

impl Plugin for HistoryPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, setup_trails)
            .add_systems(Update, (update_trails, draw_aircraft));
    }
}

#[derive(Resource)]
struct TrailMesh(Handle<Mesh>);

#[derive(Default)]
struct TrailCache {
    display: Option<HistoryDisplay>,
    next_change: f64,
}

#[derive(Default)]
struct AircraftCache {
    time: Option<f64>,
    indices: Vec<usize>,
}

impl AircraftCache {
    fn prepare(&mut self, time: f64, track_count: usize, tracks_changed: bool) {
        if tracks_changed
            || self
                .time
                .is_none_or(|previous| time < previous || time.is_nan() || previous.is_nan())
            || self.indices.len() != track_count
        {
            self.indices = vec![1; track_count];
        }
        self.time = Some(time);
    }
}

fn setup_trails(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let mesh = meshes.add(Mesh::new(
        PrimitiveTopology::LineList,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    ));
    commands.spawn((
        Mesh3d(mesh.clone()),
        MeshMaterial3d(materials.add(StandardMaterial {
            unlit: true,
            alpha_mode: AlphaMode::Add,
            fog_enabled: false,
            ..default()
        })),
        NoFrustumCulling,
    ));
    commands.insert_resource(TrailMesh(mesh));
}

fn position(point: &TrackPoint, display: &HistoryDisplay) -> Vec3 {
    Vec3::new(
        (point.longitude - display.origin.y) * display.units_per_degree.y,
        point.altitude_ft * 0.3048 * display.altitude_scale,
        -(point.latitude - display.origin.x) * display.units_per_degree.x,
    )
}

fn update_trails(
    tracks: Res<HistoricalTracks>,
    display: Res<HistoryDisplay>,
    trail: Res<TrailMesh>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut cache: Local<TrailCache>,
) {
    if !tracks.is_changed() && !display.is_changed() {
        return;
    }

    if !tracks.is_changed()
        && let Some(previous) = &cache.display
        && can_reuse_trails(previous, &display, cache.next_change)
    {
        cache.display = Some((*display).clone());
        return;
    }

    let (positions, colors) = trail_vertices(&tracks, &display);
    let mut mesh = meshes
        .get_mut(&trail.0)
        .expect("historical trail mesh must exist");
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    cache.next_change = next_trail_change(&tracks, display.current_time);
    cache.display = Some((*display).clone());
}

fn can_reuse_trails(previous: &HistoryDisplay, display: &HistoryDisplay, next_change: f64) -> bool {
    let mut previous_settings = previous.clone();
    previous_settings.current_time = display.current_time;
    display.trail_seconds.is_none()
        && display.current_time >= previous.current_time
        && display.current_time < next_change
        && previous_settings == *display
}

fn next_trail_change(tracks: &HistoricalTracks, time: f64) -> f64 {
    tracks
        .0
        .iter()
        .filter_map(|track| track.iter().skip(1).find(|point| point.time > time))
        .map(|point| point.time)
        .fold(f64::INFINITY, f64::min)
}

fn trail_vertices(
    tracks: &HistoricalTracks,
    display: &HistoryDisplay,
) -> (Vec<Vec3>, Vec<[f32; 4]>) {
    let mut positions = Vec::new();
    let mut colors = Vec::new();
    for track in &tracks.0 {
        for pair in track.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            if b.time > display.current_time {
                break;
            }
            let age = display.current_time - b.time;
            let opacity = display
                .trail_seconds
                .map_or(1.0, |seconds| (1.0 - age / seconds).clamp(0.0, 1.0) as f32);
            if opacity == 0.0 || !valid_segment(a, b) {
                continue;
            }
            let (from, to) = (position(a, display), position(b, display));
            if display.bounds.contains(from.xz()) || display.bounds.contains(to.xz()) {
                positions.extend([from, to]);
                colors.extend([[1.0, 4.0, 6.0, opacity * display.trail_opacity]; 2]);
            }
        }
    }
    (positions, colors)
}

fn draw_aircraft(
    mut gizmos: Gizmos,
    tracks: Res<HistoricalTracks>,
    display: Res<HistoryDisplay>,
    mut cache: Local<AircraftCache>,
) {
    cache.prepare(display.current_time, tracks.0.len(), tracks.is_changed());
    for (track, index) in tracks.0.iter().zip(&mut cache.indices) {
        let latest = latest_aircraft_point(track, display.current_time, index);
        if let Some(point) = latest
            && display.current_time - point.time < 120.0
        {
            let p = position(point, &display);
            if display.bounds.contains(p.xz()) {
                gizmos.line(p - Vec3::X * 100.0, p + Vec3::X * 100.0, Color::WHITE);
                gizmos.line(p - Vec3::Z * 100.0, p + Vec3::Z * 100.0, Color::WHITE);
            }
        }
    }
}

fn latest_aircraft_point<'a>(
    track: &'a [TrackPoint],
    time: f64,
    index: &mut usize,
) -> Option<&'a TrackPoint> {
    while track.get(*index).is_some_and(|point| point.time <= time) {
        *index += 1;
    }
    if *index > 1 {
        track.get(*index - 1)
    } else {
        None
    }
}

fn valid_segment(a: &TrackPoint, b: &TrackPoint) -> bool {
    let seconds = b.time - a.time;
    if seconds <= 0.0 || seconds > 300.0 || b.flags & 3 != 0 {
        return false;
    }
    let latitude = (a.latitude + b.latitude).to_radians() * 0.5;
    let longitude_delta = (b.longitude - a.longitude + 180.0).rem_euclid(360.0) - 180.0;
    let distance =
        Vec2::new(longitude_delta * latitude.cos(), b.latitude - a.latitude).length() * 111_200.0;
    f64::from(distance) / seconds <= 1_500.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_bad_positions_and_gaps() {
        let a = TrackPoint {
            time: 0.0,
            latitude: 52.0,
            longitude: 4.0,
            altitude_ft: 1000.0,
            flags: 0,
        };
        let mut b = TrackPoint {
            time: 10.0,
            latitude: 52.01,
            ..a.clone()
        };
        assert!(valid_segment(&a, &b));
        b.latitude = 53.0;
        assert!(!valid_segment(&a, &b));
        b.latitude = 52.01;
        b.time = 301.0;
        assert!(!valid_segment(&a, &b));
        b.time = 10.0;
        b.flags = 2;
        assert!(!valid_segment(&a, &b));
    }

    #[test]
    fn trail_vertices_respect_time_fade_and_bounds() {
        let point = TrackPoint {
            time: 0.0,
            latitude: 0.0,
            longitude: 0.0,
            altitude_ft: 1000.0,
            flags: 0,
        };
        let tracks = HistoricalTracks(vec![vec![
            point.clone(),
            TrackPoint {
                time: 10.0,
                longitude: 0.01,
                ..point.clone()
            },
            TrackPoint {
                time: 20.0,
                longitude: 0.02,
                ..point
            },
        ]]);
        let mut display = HistoryDisplay {
            origin: Vec2::ZERO,
            units_per_degree: Vec2::splat(1_000.0),
            current_time: 15.0,
            altitude_scale: 0.0,
            trail_opacity: 0.1,
            trail_seconds: Some(10.0),
            bounds: Rect::from_center_size(Vec2::ZERO, Vec2::splat(100.0)),
        };
        let (positions, colors) = trail_vertices(&tracks, &display);
        assert_eq!(positions.len(), 2);
        assert_eq!(colors, vec![[1.0, 4.0, 6.0, 0.05]; 2]);

        display.current_time = 20.0;
        display.bounds = Rect::from_center_size(Vec2::splat(1_000.0), Vec2::splat(1.0));
        assert!(trail_vertices(&tracks, &display).0.is_empty());
    }

    #[test]
    fn positions_render_altitude_in_meters() {
        let point = TrackPoint {
            time: 0.0,
            latitude: 0.0,
            longitude: 0.0,
            altitude_ft: 1000.0,
            flags: 0,
        };
        let display = HistoryDisplay {
            origin: Vec2::ZERO,
            units_per_degree: Vec2::ONE,
            current_time: 0.0,
            altitude_scale: 1.0,
            trail_opacity: 1.0,
            trail_seconds: None,
            bounds: Rect::default(),
        };

        assert!((position(&point, &display).y - 304.8).abs() < 0.001);
    }

    #[test]
    fn trail_cache_invalidates_for_time_boundaries_and_display_changes() {
        let point = TrackPoint {
            time: 0.0,
            latitude: 0.0,
            longitude: 0.0,
            altitude_ft: 0.0,
            flags: 0,
        };
        let tracks = HistoricalTracks(vec![vec![
            point.clone(),
            TrackPoint {
                time: 10.0,
                ..point.clone()
            },
            TrackPoint {
                time: 5.0,
                ..point
            },
        ]]);
        let display = HistoryDisplay {
            origin: Vec2::ZERO,
            units_per_degree: Vec2::ONE,
            current_time: 1.0,
            altitude_scale: 1.0,
            trail_opacity: 1.0,
            trail_seconds: None,
            bounds: Rect::default(),
        };
        let next = next_trail_change(&tracks, display.current_time);
        assert_eq!(next, 10.0);
        let mut changed = display.clone();
        changed.current_time = 9.0;
        assert!(can_reuse_trails(&display, &changed, next));
        changed.current_time = 10.0;
        assert!(!can_reuse_trails(&display, &changed, next));
        changed.current_time = 0.0;
        assert!(!can_reuse_trails(&display, &changed, next));
        changed.current_time = 2.0;
        changed.bounds = Rect::from_center_size(Vec2::ZERO, Vec2::ONE);
        assert!(!can_reuse_trails(&display, &changed, next));
        changed.bounds = display.bounds;
        changed.trail_seconds = Some(60.0);
        assert!(!can_reuse_trails(&display, &changed, next));
    }

    #[test]
    fn aircraft_cursor_preserves_prefix_behavior_for_unordered_points() {
        let point = TrackPoint {
            time: 0.0,
            latitude: 0.0,
            longitude: 0.0,
            altitude_ft: 0.0,
            flags: 0,
        };
        let track = vec![
            point.clone(),
            TrackPoint {
                time: 10.0,
                ..point.clone()
            },
            TrackPoint { time: 5.0, ..point },
        ];
        let mut index = 1;
        assert!(latest_aircraft_point(&track, 9.0, &mut index).is_none());
        assert_eq!(
            latest_aircraft_point(&track, 10.0, &mut index).map(|p| p.time),
            Some(5.0)
        );
    }

    #[test]
    fn aircraft_cursors_reset_when_time_moves_back_or_tracks_change() {
        let mut cache = AircraftCache::default();
        cache.prepare(10.0, 1, false);
        cache.indices[0] = 4;
        cache.prepare(11.0, 1, false);
        assert_eq!(cache.indices, vec![4]);
        cache.prepare(9.0, 1, false);
        assert_eq!(cache.indices, vec![1]);
        cache.indices[0] = 4;
        cache.prepare(10.0, 1, true);
        assert_eq!(cache.indices, vec![1]);
    }
}
