<h1 align="center">
    Bevy Open World
</h1>

<p align="center">
  <a href="https://github.com/evroon/bevy-open-world/actions"
    ><img
      src="https://img.shields.io/github/actions/workflow/status/evroon/bevy-open-world/ci.yml"
      alt="build status"
  /></a>
</p>

![adsb](.github/screenshots/adsb.png)
![osm](.github/screenshots/osm.png)

The OSM screenshot renderer waits for map chunks to load, vector tasks to finish, and building
meshes to spawn before capturing. Regenerate the images with
`cargo run --bin osm-screenshot -- --location monaco --output .github/screenshots/monaco.jpg`.
Use `amsterdam`, `schiphol`, `lax`, `manhattan`, `london-city`, `rio`, `florence`, `gibraltar`, or `europe` for other
views, and add
`--night` for nighttime views. Manhattan uses textured daytime buildings; London City Airport uses
a sunset sky and illuminated airport lights. Elevation tiles are required; the renderer reports
asset failures instead of capturing a flat map. The scheduled/manual workflow regenerates the OSM JPEGs. If they change, it opens
a pull request for `master` or pushes directly to the selected branch otherwise. The screenshot regression test keeps its PNG baseline and uses a
deterministic local scene, with no OSM or raster-tile requests, and allows up to 2% mean pixel error:
`cargo test --test screenshot`.
The OSM renderer draws water polygons and mapped waterways using the existing animated water material.
It also simulates surface traffic on mapped roads, railways and ferry routes. Vehicles follow mapped
one-way restrictions and class-based speeds; roads without a direction tag are treated as two-way.
Airport service traffic appears where airport areas and suitable service roads are mapped. Vehicle
geometry is hidden at night, while emissive front and rear lights use distance-dependent detail.
Traffic is shown within 15 km of the camera wherever mapped routes are loaded. Distant daytime
vehicles use small colored markers; distant nighttime vehicles use single lights. The simulation
distributes a bounded number of vehicles across distance bands.
The 15 km limit is measured in three dimensions, so surface traffic is outside the range of the
high-altitude Europe overview until the camera moves closer to the ground.
Use `--traffic-showcase` for a closer view with buildings visible:

![Street-scale daytime traffic in Monaco](.github/screenshots/traffic-day.jpg)
![Street-scale nighttime traffic in Monaco](.github/screenshots/traffic-night.jpg)

Use `--traffic-closeup` with an OSM screenshot location to frame and freeze a nearby surface vehicle;
the diagnostic hides buildings to avoid obscuring it. Use `--traffic-closeup-far` to inspect
traffic from approximately 14.9 km away, with map lights hidden to distinguish vehicle lights.
It uses OSM land-cover, land-use, and airport polygons to color the terrain by default. Disable
**Vector ground** in the OSM controls to use the selected raster tile source instead.
The supplied 3D cameras use screen-space water reflections with the atmosphere as an environment
fallback; screen-space reflections cannot show off-screen objects.
The OSM cameras retain deferred rendering and screen-space reflections, which are incompatible with
MSAA; the interactive open-world camera uses temporal anti-aliasing instead. The forward-rendered
ADS-B globe camera requests 4x MSAA.
The Europe night view uses OSM city and town locations as schematic light markers, not measured
nighttime light emissions.
On headless Linux, the test uses Mesa lavapipe as a CPU-only Vulkan adapter; set `WGPU_BACKEND=vulkan`
and `VK_ICD_FILENAMES` to the `lvp_icd*.json` file under `/usr/share/vulkan/icd.d`, and run under
Xvfb.

The ADS-B screenshot workflow renders 2025-12-30 traffic over Schiphol, London and Europe. It selects
whole aircraft tracks using a 40 km, 200 km and 5,000 km radius, respectively, around the image center.
The data comes from
[adsb.lol's historical releases](https://github.com/adsblol/globe_history_2025), available under
the [Open Database License](https://opendatacommons.org/licenses/odbl/1-0/).
To prepare another day using only Python's standard library:

```sh
python3 scripts/filter_adsblol.py 2025-12-30 --center 52.319136 4.750118 \
  --radius-km 40 --output schiphol.csv.gz
gzip -dc schiphol.csv.gz > schiphol.csv
cargo run --bin osm-screenshot -- --location schiphol --adsb-csv schiphol.csv \
  --night --output schiphol-adsb.jpg
```

The filter accepts repeated `--type` and `--icao` options, and `--source staging` or
`--archive` for local split tar parts. It keeps all points on the selected UTC day for any
matching aircraft, not just points within the radius. The download can exceed 3 GB.
`bevy_adsb::history::HistoryPlugin` draws trails on local maps; advance `current_time` and set
`trail_seconds` for fading, or use `None` to retain the complete history as in the screenshots.
The `--adsb-csv` option works with any named OSM location; supply a CSV filtered for the area of
the selected view.
The screenshots use HDR trail colors with bloom to emphasize overlapping tracks.
The screenshot workflows cache public map assets, and the ADS-B workflow also caches its filtered
historical tracks. Cache misses fetch the data again; the caches are not required by the offline
screenshot regression.

This repo contains various crates for open world rendering in Bevy.

> [!IMPORTANT]
> Most of these crates are meant as demonstrations of what is possible using Bevy and not so much
> usable as crates that can be used in other projects.
> Therefore, they're not published on crates.io for now.

Currently includes:

- [bevy-adsb](/crates/bevy-adsb/): A plugin to visualize ADS-B aircraft traffic using real-world data from ADSB.lol.
- [bevy-earth](/crates/bevy-earth/): A plugin to render a simple earth model with day/night cycle
- [bevy-flight-sim](/crates/bevy-flight-sim/): A plugin that implements flight simulator elements (instruments etc.)
- [bevy-night-sky](/crates/bevy-night-sky/): A plugin to render a a skybox of our Milky Way sky at night
- [bevy-osm](/crates/bevy-osm/): A plugin for rendering OpenStreetMap buildings, roads etc. in Bevy
- [bevy-skybox](/crates/bevy-skybox/): A plugin to render a simple skybox
- [bevy-svg](/crates/bevy-svg/): A plugin for rendering SVGs, inspired by the `bevy_svg` crate
- [bevy-terrain](/crates/bevy-terrain/): A plugin for rendering quadtree terrain in Bevy

## Resources

Assets from [streets.gl](https://github.com/StrandedKitty/streets-gl) are used under the MIT license.

See [CREDITS.md](CREDITS.md) for which resources where used.
