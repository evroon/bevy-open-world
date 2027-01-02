use crate::schema::layer::OMTLayer;
use crate::tag::Tag;
use crate::traffic::{TrafficLine, traffic_line};
use bevy::prelude::*;
use geo::{Coord, MapCoords};
use geo_types::{Geometry, LineString, Polygon};
use lyon::geom::euclid::{Point2D, UnknownUnit};
use lyon::math::point;
use mvt_reader::feature::Feature;
use mvt_reader::layer::Layer;
use mvt_reader::{Reader, error::ParserError, feature::Value};

pub type PolygonInstruction = (Vec<Tag>, OMTLayer, Vec<Point2D<f32, UnknownUnit>>);

#[derive(Debug, Clone)]
pub struct WaterwayLine {
    pub line: LineString<f64>,
    pub width: f32,
}

#[derive(Debug, Clone)]
pub struct GroundPolygon {
    pub tags: Vec<Tag>,
    pub layer: OMTLayer,
    pub polygon: Polygon<f64>,
}

#[derive(Debug, Clone)]
pub struct GroundLine {
    pub tags: Vec<Tag>,
    pub line: LineString<f64>,
}

#[derive(Debug, Clone)]
pub struct Settlement {
    pub position: Vec2,
    pub rank: u8,
}

#[derive(Debug, Default, Clone)]
pub struct VectorTile {
    pub instructions: Vec<PolygonInstruction>,
    pub water: Vec<Polygon<f64>>,
    pub waterways: Vec<WaterwayLine>,
    pub ground: Vec<GroundPolygon>,
    pub ground_lines: Vec<GroundLine>,
    pub settlements: Vec<Settlement>,
    pub traffic_lines: Vec<TrafficLine>,
}

pub fn parse_pbf(pbf_data: Vec<u8>) -> Result<VectorTile, ParserError> {
    let reader = Reader::new(pbf_data)?;
    let mut tile = VectorTile::default();

    for layer in reader.get_layer_metadata()? {
        let layer_name = OMTLayer::from_name(&layer.name);
        if layer_name != OMTLayer::TransportationName && layer_name != OMTLayer::WaterName {
            process_layer(&reader, &layer, &mut tile)?;
        }
    }

    Ok(tile)
}

fn get_tags(properties: &Feature<i32>) -> Vec<Tag> {
    properties
        .properties
        .iter()
        .flatten()
        .map(|(key, value)| Tag {
            key: key.clone(),
            val: match value {
                Value::String(s) => s.clone(),
                Value::Null => ("null").to_string(),
                Value::Bool(b) => b.to_string(),
                Value::Float(f) => f.to_string(),
                Value::Double(d) => d.to_string(),
                Value::Int(i) | Value::SInt(i) => i.to_string(),
                Value::UInt(i) => i.to_string(),
            },
        })
        .collect::<Vec<Tag>>()
}

#[inline]
fn transform_coord(coord: &Coord<i32>) -> Point2D<f32, UnknownUnit> {
    point(
        (coord.x as f32 - 2048.) / 4096.,
        (coord.y as f32 - 2048.) / 4096.,
    )
}

fn process_layer(reader: &Reader, layer: &Layer, tile: &mut VectorTile) -> Result<(), ParserError> {
    let features = reader.get_features_as::<i32>(layer.layer_index)?;
    let layer_name = OMTLayer::from_name(&layer.name);

    for feature in features {
        let tags = get_tags(&feature);
        if layer_name == OMTLayer::Place {
            let class = tags
                .iter()
                .find(|tag| tag.key == "class")
                .map(|tag| tag.val.as_str());
            if matches!(class, Some("city" | "town")) {
                let rank = tags
                    .iter()
                    .find(|tag| tag.key == "rank")
                    .and_then(|tag| tag.val.parse().ok())
                    .unwrap_or(5);
                match &feature.geometry {
                    Geometry::Point(point) => add_settlement(&mut tile.settlements, &point.0, rank),
                    Geometry::MultiPoint(points) => {
                        for point in points {
                            add_settlement(&mut tile.settlements, &point.0, rank);
                        }
                    }
                    _ => {}
                }
            }
            continue;
        }
        if layer_name == OMTLayer::Aeroway {
            let normalize = |coord: Coord<i32>| Coord {
                x: (coord.x as f64 - 2048.0) / 4096.0,
                y: (coord.y as f64 - 2048.0) / 4096.0,
            };
            match &feature.geometry {
                Geometry::Polygon(polygon) => tile.ground.push(GroundPolygon {
                    tags: tags.clone(),
                    layer: layer_name.clone(),
                    polygon: polygon.map_coords(normalize),
                }),
                Geometry::MultiPolygon(polygons) => {
                    tile.ground
                        .extend(polygons.iter().map(|polygon| GroundPolygon {
                            tags: tags.clone(),
                            layer: layer_name.clone(),
                            polygon: polygon.map_coords(normalize),
                        }));
                }
                Geometry::LineString(line) => tile.ground_lines.push(GroundLine {
                    tags: tags.clone(),
                    line: line.map_coords(normalize),
                }),
                Geometry::MultiLineString(lines) => {
                    tile.ground_lines
                        .extend(lines.iter().map(|line| GroundLine {
                            tags: tags.clone(),
                            line: line.map_coords(normalize),
                        }));
                }
                _ => {}
            }
        }
        if matches!(
            layer_name,
            OMTLayer::Landcover | OMTLayer::Landuse | OMTLayer::Park
        ) {
            let normalize = |coord: Coord<i32>| Coord {
                x: (coord.x as f64 - 2048.0) / 4096.0,
                y: (coord.y as f64 - 2048.0) / 4096.0,
            };
            let mut add_polygon = |polygon: &Polygon<i32>| {
                tile.ground.push(GroundPolygon {
                    tags: tags.clone(),
                    layer: layer_name.clone(),
                    polygon: polygon.map_coords(normalize),
                });
            };
            match &feature.geometry {
                Geometry::Polygon(polygon) => add_polygon(polygon),
                Geometry::MultiPolygon(polygons) => {
                    for polygon in polygons {
                        add_polygon(polygon);
                    }
                }
                _ => {}
            }
            continue;
        }
        if matches!(layer_name, OMTLayer::Water | OMTLayer::Waterway) {
            let normalize = |coord: Coord<i32>| Coord {
                x: (coord.x as f64 - 2048.0) / 4096.0,
                y: (coord.y as f64 - 2048.0) / 4096.0,
            };
            match &feature.geometry {
                Geometry::Polygon(polygon) => tile.water.push(polygon.map_coords(normalize)),
                Geometry::MultiPolygon(polygons) => {
                    tile.water
                        .extend(polygons.iter().map(|polygon| polygon.map_coords(normalize)));
                }
                Geometry::LineString(line) if layer_name == OMTLayer::Waterway => {
                    add_waterway(&mut tile.waterways, &tags, line.map_coords(normalize));
                }
                Geometry::MultiLineString(lines) if layer_name == OMTLayer::Waterway => {
                    for line in lines {
                        add_waterway(&mut tile.waterways, &tags, line.map_coords(normalize));
                    }
                }
                _ => {}
            }
            continue;
        }

        match &feature.geometry {
            Geometry::LineString(line_string) => {
                let poly: Vec<Point2D<f32, UnknownUnit>> =
                    line_string.into_iter().map(transform_coord).collect();
                if !poly.is_empty() {
                    if let Some(line) = traffic_line(&tags, &layer_name, &poly) {
                        tile.traffic_lines.push(line);
                    }
                    tile.instructions
                        .push((tags.clone(), layer_name.clone(), poly));
                }
            }
            Geometry::MultiLineString(multi_line_string) => {
                for polygon in multi_line_string {
                    let poly: Vec<Point2D<f32, UnknownUnit>> =
                        polygon.into_iter().map(transform_coord).collect();
                    if !poly.is_empty() {
                        if let Some(line) = traffic_line(&tags, &layer_name, &poly) {
                            tile.traffic_lines.push(line);
                        }
                        tile.instructions
                            .push((tags.clone(), layer_name.clone(), poly));
                    }
                }
            }
            Geometry::MultiPolygon(multi_polygon) => {
                for polygon in multi_polygon {
                    let poly: Vec<Point2D<f32, UnknownUnit>> = polygon
                        .exterior()
                        .into_iter()
                        .map(transform_coord)
                        .collect();

                    if !poly.is_empty() {
                        tile.instructions
                            .push((tags.clone(), layer_name.clone(), poly));
                    }
                }
            }
            Geometry::Polygon(polygon) => {
                let poly: Vec<Point2D<f32, UnknownUnit>> =
                    polygon.exterior().0.iter().map(transform_coord).collect();
                if !poly.is_empty() {
                    tile.instructions.push((tags, layer_name.clone(), poly));
                }
            }
            Geometry::MultiPoint(_) => {
                // println!("Not implemented multipoint: {layer:?} {feature:?}");
            }
            _ => {
                panic!("Not implemented: {feature:?}");
            }
        }
    }
    Ok(())
}

fn add_settlement(settlements: &mut Vec<Settlement>, coord: &Coord<i32>, rank: u8) {
    let point = transform_coord(coord);
    if (-0.5..0.5).contains(&point.x) && (-0.5..0.5).contains(&point.y) {
        settlements.push(Settlement {
            position: Vec2::new(point.x, point.y),
            rank,
        });
    }
}

fn add_waterway(waterways: &mut Vec<WaterwayLine>, tags: &[Tag], line: LineString<f64>) {
    if tags.iter().any(|tag| {
        (matches!(tag.key.as_str(), "tunnel" | "covered")
            && !matches!(tag.val.as_str(), "no" | "false" | "0"))
            || (tag.key == "brunnel" && tag.val == "tunnel")
    }) {
        return;
    }
    let class = tags
        .iter()
        .find(|tag| tag.key == "class")
        .map(|tag| tag.val.as_str());
    let width = match class {
        Some("river") => 10.0,
        Some("canal") => 8.0,
        Some("stream") => 2.0,
        _ => 1.0,
    };
    waterways.push(WaterwayLine { line, width });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffered_settlements_are_owned_by_one_tile() {
        let mut settlements = Vec::new();
        for x in [-1, 0, 4095, 4096] {
            add_settlement(&mut settlements, &Coord { x, y: 2048 }, 2);
        }
        assert_eq!(settlements.len(), 2);
        assert_eq!(settlements[0].position.x, -0.5);
        assert!(settlements[1].position.x < 0.5);
    }

    #[test]
    fn waterway_lines_skip_covered_water() {
        let line = LineString::from(vec![(0.0, 0.0), (1.0, 1.0)]);
        let mut waterways = Vec::new();
        add_waterway(
            &mut waterways,
            &[Tag {
                key: "tunnel".into(),
                val: "culvert".into(),
            }],
            line.clone(),
        );
        assert!(waterways.is_empty());
        add_waterway(
            &mut waterways,
            &[Tag {
                key: "class".into(),
                val: "river".into(),
            }],
            line,
        );
        assert_eq!(waterways[0].width, 10.0);
    }

    #[test]
    fn existing_vector_tiles_preserve_water_and_other_features() {
        let fixtures: [&[u8]; 4] = [
            include_bytes!("../../../assets/osm/169.pbf"),
            include_bytes!("../../../assets/osm/1349.pbf"),
            include_bytes!("../../../assets/osm/2700.pbf"),
            include_bytes!("../../../assets/osm/3212.pbf"),
        ];
        let tiles: Vec<_> = fixtures
            .into_iter()
            .map(|bytes| parse_pbf(bytes.to_vec()).expect("valid vector tile"))
            .collect();
        assert!(tiles.iter().any(|tile| !tile.water.is_empty()));
        assert!(tiles.iter().any(|tile| !tile.instructions.is_empty()));
    }
}
