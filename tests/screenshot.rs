use std::{
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use image::ImageReader;

const MAX_MEAN_PIXEL_ERROR: f64 = 0.02;
const REFERENCE_IMAGE: &str = ".github/screenshots/simple-scene.png";

#[test]
fn generated_simple_scene_matches_committed_image() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock should be after the Unix epoch")
        .as_nanos();
    let generated_path = std::env::temp_dir().join(format!(
        "bevy-open-world-simple-{}-{nonce}.png",
        std::process::id()
    ));
    let status = Command::new(env!("CARGO_BIN_EXE_osm-screenshot"))
        .args([
            "--scene",
            "simple",
            "--output",
            generated_path
                .to_str()
                .expect("temporary image path should be valid UTF-8"),
            "--settle-seconds",
            "1",
        ])
        .status()
        .expect("screenshot command should start");
    assert!(status.success(), "simple scene screenshot command failed");

    let generated = ImageReader::open(&generated_path)
        .expect("generated screenshot should exist")
        .decode()
        .expect("generated screenshot should be a decodable image")
        .to_rgb8();
    let reference = ImageReader::open(REFERENCE_IMAGE)
        .expect("committed screenshot should exist")
        .decode()
        .expect("committed screenshot should be a decodable image")
        .to_rgb8();
    assert_eq!(
        generated.dimensions(),
        reference.dimensions(),
        "screenshot dimensions differ"
    );

    let total_error: u64 = generated
        .pixels()
        .zip(reference.pixels())
        .flat_map(|(generated, reference)| {
            generated
                .0
                .into_iter()
                .zip(reference.0)
                .map(|(generated, reference)| u64::from(generated.abs_diff(reference)))
        })
        .sum();
    let channel_count = u64::from(generated.width()) * u64::from(generated.height()) * 3;
    let mean_error = total_error as f64 / (channel_count as f64 * 255.0);

    assert!(
        mean_error <= MAX_MEAN_PIXEL_ERROR,
        "simple scene mean pixel error {:.2}% exceeds 2%",
        mean_error * 100.0
    );

    std::fs::remove_file(generated_path).expect("temporary generated screenshot should be removed");
}
