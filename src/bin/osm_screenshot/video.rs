use core::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use std::{path::PathBuf, sync::Arc, time::Instant};

use bevy::{
    prelude::*,
    render::view::screenshot::{Screenshot, ScreenshotCaptured},
    time::TimeUpdateStrategy,
};
use bevy_adsb::history::HistoryDisplay;

use super::{SCREENSHOT_TIMEOUT, ScreenshotOptions};

const FPS: u32 = 30;
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    NotStarted,
    Advance,
    Capture,
    Pending,
}

#[derive(Resource)]
pub(super) struct VideoCapture {
    directory: PathBuf,
    frame: u32,
    frame_count: u32,
    phase: Phase,
    initial_rotation: Option<Quat>,
    requested_at: Instant,
    completed: Arc<AtomicBool>,
    benchmark_start: Instant,
    benchmark_save: Duration,
    benchmark_updates: u32,
}

impl VideoCapture {
    pub(super) fn new(directory: PathBuf, seconds: u32, completed: Arc<AtomicBool>) -> Self {
        Self {
            directory,
            frame: 0,
            frame_count: FPS * seconds,
            phase: Phase::NotStarted,
            initial_rotation: None,
            requested_at: Instant::now(),
            completed,
            benchmark_start: Instant::now(),
            benchmark_save: Duration::ZERO,
            benchmark_updates: 0,
        }
    }

    pub(super) fn started(&self) -> bool {
        self.phase != Phase::NotStarted
    }

    pub(super) fn start(
        &mut self,
        time: &mut Time<Virtual>,
        strategy: &mut TimeUpdateStrategy,
        history: Option<&mut HistoryDisplay>,
    ) {
        time.pause();
        self.benchmark_start = Instant::now();
        *strategy =
            TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / f64::from(FPS)));
        if let Some(history) = history {
            history.current_time -= f64::from(self.frame_count) / f64::from(FPS);
            history.bounds =
                Rect::from_center_size(history.bounds.center(), history.bounds.size() * 1.5);
        }
        self.phase = Phase::Advance;
    }
}

pub(super) fn pan_camera(
    mut video: Option<ResMut<VideoCapture>>,
    mut cameras: Query<&mut Transform, With<Camera3d>>,
    mut history: Option<ResMut<HistoryDisplay>>,
) {
    let Some(video) = video.as_deref_mut() else {
        return;
    };
    if video.phase != Phase::Capture {
        return;
    }
    for mut camera in &mut cameras {
        let initial = *video.initial_rotation.get_or_insert(camera.rotation);
        let angle = 10.0_f32.to_radians() * video.frame as f32 / (video.frame_count - 1) as f32;
        camera.rotation = Quat::from_rotation_y(angle) * initial;
    }
    if let Some(history) = history.as_deref_mut() {
        history.current_time += 1.0 / f64::from(FPS);
    }
}

pub(super) fn capture_frame(
    mut video: Option<ResMut<VideoCapture>>,
    mut time: ResMut<Time<Virtual>>,
    options: Res<ScreenshotOptions>,
    mut commands: Commands,
    mut app_exit: MessageWriter<AppExit>,
) {
    let Some(video) = video.as_deref_mut() else {
        return;
    };
    video.benchmark_updates += 1;
    match video.phase {
        Phase::Advance => {
            time.unpause();
            video.phase = Phase::Capture;
        }
        Phase::Capture => {
            time.pause();
            video.requested_at = Instant::now();
            video.phase = Phase::Pending;
            commands
                .spawn(Screenshot::primary_window())
                .observe(save_frame);
        }
        Phase::Pending if video.requested_at.elapsed() >= SCREENSHOT_TIMEOUT => {
            eprintln!("Timed out waiting for video frame {}", video.frame);
            options.failed.store(true, Ordering::Relaxed);
            app_exit.write(AppExit::error());
        }
        Phase::NotStarted | Phase::Pending => {}
    }
}

fn save_frame(
    capture: On<ScreenshotCaptured>,
    mut video: ResMut<VideoCapture>,
    options: Res<ScreenshotOptions>,
    mut app_exit: MessageWriter<AppExit>,
) {
    let output = video
        .directory
        .join(format!("frame-{:04}.png", video.frame));
    let started = Instant::now();
    let result = capture
        .image
        .clone()
        .try_into_dynamic()
        .map_err(|error| error.to_string())
        .and_then(|image| {
            image
                .to_rgb8()
                .save(&output)
                .map_err(|error| error.to_string())
        });
    video.benchmark_save += started.elapsed();
    if let Err(error) = result {
        eprintln!("Could not save {}: {error}", output.display());
        options.failed.store(true, Ordering::Relaxed);
        app_exit.write(AppExit::error());
        return;
    }
    video.frame += 1;
    if video.frame == 30 {
        eprintln!(
            "BENCHMARK frames={} elapsed={:?} png_save={:?} updates={}",
            video.frame,
            video.benchmark_start.elapsed(),
            video.benchmark_save,
            video.benchmark_updates
        );
        video.completed.store(true, Ordering::Relaxed);
        app_exit.write(AppExit::Success);
    } else {
        video.phase = Phase::Advance;
    }
}
