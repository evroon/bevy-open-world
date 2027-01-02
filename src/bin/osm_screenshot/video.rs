use core::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use std::{path::PathBuf, sync::Arc, time::Instant};

use bevy::{
    prelude::*,
    render::{
        Render, RenderApp, RenderSystems,
        camera::{ExtractedCamera, sort_cameras},
        extract_resource::{ExtractResource, ExtractResourcePlugin},
        view::screenshot::{Capturing, Screenshot, ScreenshotCaptured},
    },
    time::TimeUpdateStrategy,
};
use bevy_adsb::history::HistoryDisplay;

use super::{SCREENSHOT_TIMEOUT, ScreenshotOptions};

const FPS: u32 = 30;

#[derive(Clone, Default, ExtractResource, Resource)]
pub(super) struct SkipVideoRender(bool);

pub(super) fn configure_render(app: &mut App) {
    app.init_resource::<SkipVideoRender>()
        .add_plugins(ExtractResourcePlugin::<SkipVideoRender>::default());
    app.sub_app_mut(RenderApp).add_systems(
        Render,
        skip_video_render
            .before(sort_cameras)
            .in_set(RenderSystems::CreateViews),
    );
}

fn skip_video_render(
    mut commands: Commands,
    skip: Option<Res<SkipVideoRender>>,
    cameras: Query<Entity, With<ExtractedCamera>>,
) {
    if skip.is_some_and(|skip| skip.0) {
        // Keep submitting render work so the screenshot readback can complete.
        for entity in &cameras {
            commands.entity(entity).remove::<ExtractedCamera>();
        }
    }
}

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
    screenshot: Option<Entity>,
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
            screenshot: None,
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
    capturing: Query<(), With<Capturing>>,
    mut skip_render: Option<ResMut<SkipVideoRender>>,
    mut commands: Commands,
    mut app_exit: MessageWriter<AppExit>,
) {
    let Some(video) = video.as_deref_mut() else {
        return;
    };
    let Some(skip_render) = skip_render.as_deref_mut() else {
        eprintln!("Video render control is not initialized");
        options.failed.store(true, Ordering::Relaxed);
        app_exit.write(AppExit::error());
        return;
    };
    // Capturing is inserted after the screenshot has been extracted for rendering.
    let skip = video.phase == Phase::Pending
        && video
            .screenshot
            .is_some_and(|entity| capturing.contains(entity));
    if skip_render.0 != skip {
        skip_render.0 = skip;
    }
    match video.phase {
        Phase::Advance => {
            time.unpause();
            video.phase = Phase::Capture;
        }
        Phase::Capture => {
            time.pause();
            video.requested_at = Instant::now();
            video.phase = Phase::Pending;
            video.screenshot = Some(
                commands
                    .spawn(Screenshot::primary_window())
                    .observe(save_frame)
                    .id(),
            );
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
    if let Err(error) = result {
        eprintln!("Could not save {}: {error}", output.display());
        options.failed.store(true, Ordering::Relaxed);
        app_exit.write(AppExit::error());
        return;
    }
    video.frame += 1;
    if video.frame == video.frame_count {
        video.completed.store(true, Ordering::Relaxed);
        app_exit.write(AppExit::Success);
    } else {
        video.phase = Phase::Advance;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_render_only_for_the_pending_video_screenshot() {
        let mut app = App::new();
        let screenshot = app.world_mut().spawn_empty().id();
        let unrelated = app.world_mut().spawn(Capturing).id();
        let mut video = VideoCapture::new(PathBuf::new(), 30, Arc::new(AtomicBool::new(false)));
        video.phase = Phase::Pending;
        video.screenshot = Some(screenshot);
        app.insert_resource(video)
            .insert_resource(SkipVideoRender::default())
            .insert_resource(Time::<Virtual>::default())
            .insert_resource(ScreenshotOptions {
                output: PathBuf::new(),
                settle_time: Duration::ZERO,
                elapsed: Duration::ZERO,
                settled: Duration::ZERO,
                since_capture: Duration::ZERO,
                requested: true,
                failed: Arc::new(AtomicBool::new(false)),
            })
            .add_message::<AppExit>()
            .add_systems(Update, capture_frame);

        app.update();
        assert!(!app.world().resource::<SkipVideoRender>().0);

        app.world_mut().entity_mut(screenshot).insert(Capturing);
        app.update();
        assert!(app.world().resource::<SkipVideoRender>().0);

        app.world_mut().entity_mut(screenshot).remove::<Capturing>();
        app.update();
        assert!(!app.world().resource::<SkipVideoRender>().0);
        assert!(app.world().get::<Capturing>(unrelated).is_some());

        app.world_mut().entity_mut(screenshot).insert(Capturing);
        app.world_mut().resource_mut::<VideoCapture>().phase = Phase::Advance;
        app.update();
        assert!(!app.world().resource::<SkipVideoRender>().0);
    }
}
