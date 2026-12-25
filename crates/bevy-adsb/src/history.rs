//! Rendering of filtered historical aircraft tracks on a local map.

use std::{
    fs::File,
    io::{self, BufRead, BufReader},
    path::Path,
};

use bevy::prelude::*;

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
#[derive(Resource)]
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
        app.add_systems(Update, draw_history);
    }
}

fn draw_history(mut gizmos: Gizmos, tracks: Res<HistoricalTracks>, display: Res<HistoryDisplay>) {
    let position = |point: &TrackPoint| {
        Vec3::new(
            (point.longitude - display.origin.y) * display.units_per_degree.y,
            (point.altitude_ft * 0.3048 * display.altitude_scale).max(100.0),
            -(point.latitude - display.origin.x) * display.units_per_degree.x,
        )
    };
    for track in &tracks.0 {
        let mut latest = None;
        for pair in track.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            if b.time > display.current_time {
                break;
            }
            latest = Some(b);
            let age = display.current_time - b.time;
            let opacity = display
                .trail_seconds
                .map_or(1.0, |seconds| (1.0 - age / seconds).clamp(0.0, 1.0) as f32);
            if opacity == 0.0 || !valid_segment(a, b) {
                continue;
            }
            let (from, to) = (position(a), position(b));
            if display.bounds.contains(from.xz()) || display.bounds.contains(to.xz()) {
                gizmos.line(
                    from,
                    to,
                    Color::srgba(1.0, 0.7, 0.2, opacity * display.trail_opacity),
                );
            }

            fn valid_segment(a: &TrackPoint, b: &TrackPoint) -> bool {
                let seconds = b.time - a.time;
                if seconds <= 0.0 || seconds > 300.0 || b.flags & 3 != 0 {
                    return false;
                }
                let latitude = (a.latitude + b.latitude).to_radians() * 0.5;
                let longitude_delta = (b.longitude - a.longitude + 180.0).rem_euclid(360.0) - 180.0;
                let distance = Vec2::new(longitude_delta * latitude.cos(), b.latitude - a.latitude)
                    .length()
                    * 111_200.0;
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
            }
        }
        if let Some(point) = latest
            && display.current_time - point.time < 120.0
        {
            let p = position(point);
            if display.bounds.contains(p.xz()) {
                gizmos.line(p - Vec3::X * 100.0, p + Vec3::X * 100.0, Color::WHITE);
                gizmos.line(p - Vec3::Z * 100.0, p + Vec3::Z * 100.0, Color::WHITE);
            }
        }
    }
}
