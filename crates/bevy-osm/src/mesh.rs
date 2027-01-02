use bevy::{
    asset::RenderAssetUsages,
    mesh::{Indices, PrimitiveTopology},
    prelude::*,
};
use lyon::{
    geom::euclid::{Point2D, UnknownUnit},
    math::Point,
    path::Path,
};
use lyon_tessellation::{
    BuffersBuilder, FillOptions, FillTessellator, FillVertex, FillVertexConstructor, LineJoin,
    Side, StrokeOptions, StrokeTessellator, StrokeVertex, StrokeVertexConstructor,
};

use crate::osm_types::BuildingClass;

type IndexType = u32;
/// A vertex with all the necessary attributes to be inserted into a Bevy
/// [`Mesh`](bevy::render::mesh::Mesh).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vertex {
    pub position: [f32; 2],
    pub color: [f32; 4],
    pub uv: [f32; 2],
}
pub type VertexBuffers = lyon_tessellation::VertexBuffers<Vertex, IndexType>;
/// Zero-sized type used to implement various vertex construction traits from
/// Lyon.
pub struct VertexConstructor {
    pub color: Color,
}

/// Enables the construction of a [`Vertex`] when using a `FillTessellator`.
impl FillVertexConstructor<Vertex> for VertexConstructor {
    fn new_vertex(&mut self, vertex: FillVertex) -> Vertex {
        Vertex {
            position: [vertex.position().x, vertex.position().y],
            color: self.color.to_linear().to_f32_array(),
            uv: [vertex.position().x, vertex.position().y],
        }
    }
}

/// Enables the construction of a [`Vertex`] when using a `StrokeTessellator`.
impl StrokeVertexConstructor<Vertex> for VertexConstructor {
    fn new_vertex(&mut self, vertex: StrokeVertex) -> Vertex {
        Vertex {
            position: [vertex.position().x, vertex.position().y],
            color: self.color.to_linear().to_f32_array(),
            uv: [
                if vertex.side() == Side::Positive {
                    1.0
                } else {
                    0.0
                },
                vertex.advancement(),
            ],
        }
    }
}

/// A marker component for our shapes so we can query them separately from the ground plane
#[derive(Component)]
pub struct Shape;

pub enum Layer {
    Background,
    Foreground,
    OnTop,
}

impl Layer {
    pub fn get_z(&self) -> f32 {
        match self {
            Layer::Background => -2.0 / 4096.,
            Layer::Foreground => -1.0 / 4096.,
            Layer::OnTop => 0.0,
        }
    }
}

pub struct StrokeInstruction {
    pub color: Color,
    pub width: f32,
    pub polygon: Vec<Point2D<f32, UnknownUnit>>,
}
pub struct BuildingInstruction {
    pub class: Option<BuildingClass>,
    pub height: f32,
    pub offset_above_ground_level: f32,
    pub polygon: Vec<Point2D<f32, UnknownUnit>>,
}

pub struct FillInstruction {
    pub color: Color,
    pub layer: Layer,
    pub polygon: Vec<Point2D<f32, UnknownUnit>>,
}

#[derive(Eq, PartialEq, Hash, Clone)]
pub enum LightColor {
    Blue,
    Green,
    Orange,
    Red,
    White,
    Yellow,
    Motorway,
    Arterial,
    Local,
    Settlement,
    Rail,
    RunwayCenter,
    RunwayEdge,
    Approach,
    TaxiwayCenter,
    TaxiwayEdge,
    Jetway,
    Threshold,
    ApproachRed,
    Apron,
}

pub struct LightInstruction {
    pub trans: Vec3,
    pub color: LightColor,
}

pub enum BuildInstruction {
    Fill(FillInstruction),
    Stroke(StrokeInstruction),
    Building(BuildingInstruction),
    Light(LightInstruction),
    None,
}

pub fn spawn_stroke_mesh(points: Vec<Point>, instruction: StrokeInstruction) -> Mesh {
    let mut path_builder = Path::builder();
    path_builder.begin(points[0]);
    for p in points[1..].iter() {
        path_builder.line_to(*p);
    }
    path_builder.end(false);

    let mut buffers = VertexBuffers::new();
    let mut tess = StrokeTessellator::new();
    let constructor = VertexConstructor {
        color: instruction.color,
    };

    if let Err(e) = tess.tessellate_path(
        &path_builder.build(),
        &StrokeOptions::default()
            .with_line_width(instruction.width)
            .with_line_join(LineJoin::Bevel),
        &mut BuffersBuilder::new(&mut buffers, constructor),
    ) {
        error!("StrokeTessellator error: {:?}", e);
    }

    build_mesh(&buffers, 1.0 / 4096.)
}

pub fn spawn_fill_mesh(points: Vec<Point>, instruction: FillInstruction) -> Mesh {
    let mut path_builder = Path::builder();
    path_builder.begin(points[0]);
    for p in points[1..].iter() {
        path_builder.line_to(*p);
    }
    path_builder.end(true);

    let mut buffers = VertexBuffers::new();
    let mut tess = FillTessellator::new();
    let constructor = VertexConstructor {
        color: instruction.color,
    };

    if let Err(e) = tess.tessellate_path(
        &path_builder.build(),
        &FillOptions::default(),
        &mut BuffersBuilder::new(&mut buffers, constructor),
    ) {
        error!("FillTessellator error: {:?}", e);
    }

    build_mesh(&buffers, instruction.layer.get_z())
}

pub fn build_mesh(buffers: &VertexBuffers, z: f32) -> Mesh {
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    mesh.insert_indices(Indices::U32(buffers.indices.clone()));
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_POSITION,
        buffers
            .vertices
            .iter()
            .map(|v| [v.position[0], z, v.position[1]])
            .collect::<Vec<[f32; 3]>>(),
    );
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_COLOR,
        buffers
            .vertices
            .iter()
            .map(|v| v.color)
            .collect::<Vec<[f32; 4]>>(),
    );
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_UV_0,
        buffers.vertices.iter().map(|v| v.uv).collect::<Vec<_>>(),
    );

    mesh
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stroke_mesh_finalizes_open_path_before_tessellation() {
        let mesh = spawn_stroke_mesh(
            vec![Point::new(0.0, 0.0), Point::new(1.0, 0.0)],
            StrokeInstruction {
                color: Color::WHITE,
                width: 1.0,
                polygon: Vec::new(),
            },
        );

        assert!(mesh.indices().is_some());
        let Some(bevy::mesh::VertexAttributeValues::Float32x2(uvs)) =
            mesh.attribute(Mesh::ATTRIBUTE_UV_0)
        else {
            panic!("stroke UVs missing");
        };
        assert!(uvs.iter().any(|uv| uv[1] == 0.0));
        assert!(uvs.iter().any(|uv| uv[1] == 1.0));
        assert!(uvs.iter().any(|uv| uv[0] == 0.0));
        assert!(uvs.iter().any(|uv| uv[0] == 1.0));
    }
}
