# Agent notes

## Rust project

- This is a Rust 2024 Cargo workspace; local crates live under `crates/*`.
- In agent sessions, do not compile code or run formatting, tests, or linters locally. Run these through GitHub Actions workflows instead.
- Run focused tests with `cargo test -p <crate> --lib`; the CI suite is `cargo test --all-features --workspace`.
- Before handoff, run `cargo fmt --all -- --check` and `cargo clippy --all-targets --all-features -- -D warnings`.
- `unsafe_code` is denied and workspace Clippy warnings are errors. Keep Git dependencies pinned to the revisions in `Cargo.toml`.

## Headless Bevy rendering

- CPU-only rendering uses Vulkan with Mesa lavapipe, not a GPU adapter. Install `libasound2-dev libudev-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-0 mesa-vulkan-drivers xvfb`.
- Select the ICD and run under Xvfb:
  ```sh
  export WGPU_BACKEND=vulkan
  export VK_ICD_FILENAMES="$(find /usr/share/vulkan/icd.d -maxdepth 1 -name 'lvp_icd*.json' -print -quit)"
  xvfb-run -a cargo test --all-features --workspace
  ```
- For the offline screenshot regression, run `xvfb-run -a cargo test --test screenshot`. It compares a deterministic simple scene; do not add OSM or raster requests to that test.
- Keep the screenshot test on `ubuntu-24.04`: newer `ubuntu-latest` images changed Mesa/llvmpipe enough to exceed the test's 2% image-error tolerance.
- Generate map images with `cargo run --bin osm-screenshot -- --location monaco --output .github/screenshots/monaco.jpg --flat-elevation`; use `amsterdam` or `schiphol` for the other views. The OSM workflow uses flat elevation when elevation tiles are unavailable.
- Keep the quadtree root centered at the requested coordinate within its coarse tile; centering every root at zero makes different locations in the same parent tile render the same area. Building features with a `class` tag must pass through to the `OMTLayer::Building` handler. Wait for required map chunks/assets before capturing, and visually inspect generated images.

## Copilot sessions and networked rendering

- Direct public tile requests may fail DNS in a Copilot session even when URL requests are enabled. This is an environment/network limitation, not necessarily a bad tile URL. Prefer the GitHub Actions runner for network-dependent OSM rendering; manually dispatch with `gh workflow run update-osm-screenshots.yml --ref <branch>`, then inspect it with `gh run watch <run-id> --exit-status` and `gh run view <run-id> --log`.
- Visually verify the generated images. The workflow pushes changed images directly to non-`master` branches. On `master` it opens a pull request, which requires repository Settings → Actions → General → “Allow GitHub Actions to create and approve pull requests”; `pull-requests: write` alone does not enable that setting.
