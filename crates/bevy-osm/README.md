# OpenStreetMap scenes

## Monaco

![Generated Monaco OSM scene](../../.github/screenshots/monaco.jpg)

## Amsterdam

![Generated Amsterdam OSM scene](../../.github/screenshots/amsterdam.jpg)

## Schiphol

![Generated Schiphol OSM scene](../../.github/screenshots/schiphol.jpg)

## Schiphol at night

![Generated Schiphol OSM night scene](../../.github/screenshots/schiphol-night.jpg)

## Los Angeles International Airport at night

![Generated LAX OSM night scene](../../.github/screenshots/lax-night.jpg)

Night lighting is procedural, not a survey of installed fixtures. Road and rail
lights use approximate 30-45 m class-dependent spacing, comparable to the
[30-50 m range](https://github.com/minhe51805/UrbanReflex/blob/main/config/config.py)
used in another synthetic streetlight model. Airport lighting uses
white runway centerlines at 15.24 m, white runway edges, blue taxiway edges,
green taxiway centerlines, and simplified approach lights based on
[FAA airport lighting guidance](https://www.faa.gov/air_traffic/publications/atpubs/aim_html/chap2_section_1.html).
Tile boundaries and source geometry can limit the inferred approach layout.
Runway threshold, approach and touchdown patterns are illustrative and do not
represent surveyed installations or directional lighting. Apron floodlights
are placed procedurally where apron polygons are available.
Jetway lights require jetway geometry; the current OpenMapTiles aeroway schema
does not provide it, so they cannot be shown with the default tile source.
Light sizes are exaggerated for visibility at map scale. Night screenshots use
HDR and bloom; other cameras need HDR, tonemapping and bloom to show the glow.
Underground or indoor segments are excluded when the source includes tunnel,
covered, indoor, underground location or negative layer/level metadata.
Building façades receive simulated illuminated windows inspired by
[streets.gl](https://github.com/StrandedKitty/streets-gl).
Set `OSMConfig::textured_buildings` and `textured_surfaces` to use textured
building façades, roofs, roads and railways. Material tags are used when
available; the default tile source does not preserve every OSM material tag.
