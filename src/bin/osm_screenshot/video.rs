use core::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
    thread::{self, JoinHandle},
    time::Instant,
};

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
    writer: FrameWriter,
}

impl VideoCapture {
    pub(super) fn new(
        directory: PathBuf,
        seconds: u32,
        completed: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        Ok(Self {
            directory,
            frame: 0,
            frame_count: FPS * seconds,
            phase: Phase::NotStarted,
            initial_rotation: None,
            requested_at: Instant::now(),
            completed,
            writer: FrameWriter::new()?,
        })
    }

    struct FrameWriter {
        sender: Option<mpsc::SyncSender<(PathBuf, Image)>>,
        worker: Option<JoinHandle<Result<(), String>>>,
    }

    impl FrameWriter {
        fn new() -> Result<Self, String> {
            let (sender, receiver) = mpsc::sync_channel::<(PathBuf, Image)>(2);
            let worker = thread::Builder::new()
                .name("video-frame-writer".to_owned())
                .spawn(move || {
                    for (output, image) in receiver {
                        image
                            .try_into_dynamic()
                            .map_err(|error| error.to_string())
                            .and_then(|image| {
                                image
                                    .to_rgb8()
                                    .save(&output)
                                    .map_err(|error| error.to_string())
                            })
                            .map_err(|error| format!("Could not save {}: {error}", output.display()))?;
                    }
                    Ok(())
                })
                .map_err(|error| format!("Could not start video frame writer: {error}"))?;
            Ok(Self {
                sender: Some(sender),
                worker: Some(worker),
            })
        }

        fn send(&mut self, output: PathBuf, image: Image) -> Result<(), String> {
            let sender = self
                .sender
                .as_ref()
                .ok_or_else(|| "Video frame writer is closed".to_owned())?;
            if sender.send((output, image)).is_err() {
                return self.finish().and(Err("Video frame writer stopped unexpectedly".to_owned()));
            }
            Ok(())
        }

        fn finish(&mut self) -> Result<(), String> {
            self.sender.take();
            self.worker
                .take()
                .ok_or_else(|| "Video frame writer is closed".to_owned())?
                .join()
                .map_err(|_| "Video frame writer panicked".to_owned())?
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
    mut commands: Commands,
    mut app_exit: MessageWriter<AppExit>,
) {
    let Some(video) = video.as_deref_mut() else {
        return;
    };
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
    if let Err(error) = video.writer.send(output, capture.image.clone()) {
        eprintln!("{error}");
        options.failed.store(true, Ordering::Relaxed);
        app_exit.write(AppExit::error());
        return;
    }
    video.frame += 1;
    if video.frame == video.frame_count {
        if let Err(error) = video.writer.finish() {
            eprintln!("{error}");
            options.failed.store(true, Ordering::Relaxed);
            app_exit.write(AppExit::error());
            return;
        }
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
    fn frame_writer_finishes_all_queued_frames() {
        let directory = std::env::temp_dir().join(format!(
            "video-frame-writer-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        ));
        std::fs::create_dir(&directory).expect("create frame directory");
        let mut writer = FrameWriter::new().expect("frame writer starts");
        for frame in 0..3 {
            writer
                .send(directory.join(format!("frame-{frame}.png")), Image::default())
                .expect("frame queued");
        }
        writer.finish().expect("frames saved");
        for frame in 0..3 {
            let path = directory.join(format!("frame-{frame}.png"));
            let bytes = std::fs::read(&path).expect("frame exists");
            assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
            std::fs::remove_file(path).expect("remove frame");
        }
        std::fs::remove_dir(directory).expect("remove frame directory");
    }

    #[test]
    fn frame_writer_reports_errors_before_finishing() {
        let mut writer = FrameWriter::new().expect("frame writer starts");
        let output = std::env::temp_dir()
            .join(format!("missing-video-frame-parent-{}", std::process::id()))
            .join("frame.png");
        writer.send(output, Image::default()).expect("frame queued");
        assert!(writer.finish().is_err());
    }
}
