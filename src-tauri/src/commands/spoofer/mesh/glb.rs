//! Encode the static geometry produced by prepare_upload. Each mesh gets
//! its own views and accessors, so its indices stay local to the mesh.
use super::Geometry;
use serde_json::{json, Value};
use std::collections::HashSet;

const VERTEX_STRIDE: usize = 36;

pub(super) fn container(bytes: &[u8]) -> Result<gltf::binary::Glb<'_>, String> {
    if bytes.len() < 20 || super::u32_at(bytes, 8)? as usize != bytes.len() {
        return Err("Invalid GLB length".into());
    }
    gltf::binary::Glb::from_slice(bytes).map_err(|error| format!("Could not read GLB: {error}"))
}

#[derive(Default)]
struct Scene {
    nodes: Vec<Value>,
    meshes: Vec<Value>,
    views: Vec<Value>,
    accessors: Vec<Value>,
    binary: Vec<u8>,
}

impl Scene {
    fn add_mesh(
        &mut self,
        name: &str,
        vertices: usize,
        indices: usize,
        min: [f32; 3],
        max: [f32; 3],
    ) {
        let mesh = self.meshes.len();
        let view = self.views.len();
        let accessor = self.accessors.len();
        let offset = self.binary.len();
        let vertex_bytes = vertices * VERTEX_STRIDE;
        let mut node = json!({"mesh": mesh});
        let mut definition = json!({"primitives":[{
            "attributes":{"POSITION":accessor,"NORMAL":accessor+1,"TEXCOORD_0":accessor+2,"COLOR_0":accessor+3},
            "indices":accessor+4
        }]});
        if !name.is_empty() {
            node["name"] = json!(name);
            definition["name"] = json!(name);
        }
        self.nodes.push(node);
        self.meshes.push(definition);
        self.views.extend([
            json!({"buffer":0,"byteOffset":offset,"byteLength":vertex_bytes,"byteStride":VERTEX_STRIDE,"target":34962}),
            json!({"buffer":0,"byteOffset":offset+vertex_bytes,"byteLength":indices*4,"target":34963}),
        ]);
        self.accessors.extend([
            json!({"bufferView":view,"byteOffset":0,"componentType":5126,"count":vertices,"type":"VEC3","min":min,"max":max}),
            json!({"bufferView":view,"byteOffset":12,"componentType":5126,"count":vertices,"type":"VEC3"}),
            json!({"bufferView":view,"byteOffset":24,"componentType":5126,"count":vertices,"type":"VEC2"}),
            json!({"bufferView":view,"byteOffset":32,"componentType":5121,"normalized":true,"count":vertices,"type":"VEC4"}),
            json!({"bufferView":view+1,"componentType":5125,"count":indices,"type":"SCALAR"}),
        ]);
    }

    fn finish(self) -> Result<Vec<u8>, String> {
        if self.nodes.is_empty() {
            return Err("Mesh contains no geometry".into());
        }
        let document = json!({
            "asset":{"version":"2.0","generator":"TrapSpoofer"},
            "scene":0,"scenes":[{"nodes":(0..self.nodes.len()).collect::<Vec<_>>()}],
            "nodes":self.nodes,"meshes":self.meshes,"buffers":[{"byteLength":self.binary.len()}],
            "bufferViews":self.views,"accessors":self.accessors
        });
        let json = serde_json::to_vec(&document).map_err(|_| "Could not encode mesh metadata")?;
        gltf::binary::Glb {
            header: gltf::binary::Header { magic: *b"glTF", version: 2, length: 0 },
            json: json.into(),
            bin: Some(self.binary.into()),
        }
        .to_vec()
        .map_err(|_| "Could not encode GLB".into())
    }
}

pub(super) fn encode(parts: Vec<(String, Geometry)>) -> Result<Vec<u8>, String> {
    let mut scene = Scene::default();
    for (name, geometry) in parts {
        if geometry.vertices.is_empty() || geometry.faces.is_empty() {
            return Err("Mesh contains no geometry".into());
        }
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for vertex in &geometry.vertices {
            for i in 0..3 {
                if !vertex.position[i].is_finite() {
                    return Err("Mesh contains a non-finite coordinate".into());
                }
                min[i] = min[i].min(vertex.position[i]);
                max[i] = max[i].max(vertex.position[i]);
            }
        }
        let vertices = geometry.vertices.len();
        let indices = geometry.faces.len() * 3;
        scene.add_mesh(&name, vertices, indices, min, max);
        scene.binary.reserve(vertices * VERTEX_STRIDE + indices * 4);
        for vertex in geometry.vertices {
            for value in vertex.position.iter().chain(&vertex.normal).chain(&vertex.uv) {
                scene.binary.extend_from_slice(&value.to_le_bytes());
            }
            scene.binary.extend_from_slice(&vertex.color);
        }
        for index in geometry.faces.iter().flatten() {
            scene.binary.extend_from_slice(&index.to_le_bytes());
        }
    }
    scene.finish()
}

/// Only accepts the single-mesh GLBs produced above, never arbitrary user
/// GLBs. Copy the prepared bytes without recomputing normals or applying
/// centering and the version-specific orientation correction a second time.
pub(crate) fn bundle_glbs(parts: &[(&str, &[u8])]) -> Result<Vec<u8>, String> {
    #[derive(serde::Deserialize)]
    struct Accessor {
        count: usize,
        min: Option<[f32; 3]>,
        max: Option<[f32; 3]>,
    }
    #[derive(serde::Deserialize)]
    struct Layout {
        accessors: [Accessor; 5],
    }
    let mut names = HashSet::new();
    let mut scene = Scene::default();
    for &(name, bytes) in parts {
        if name.trim().is_empty() || !names.insert(name) {
            return Err("A mesh bundle needs unique, nonempty node names".into());
        }
        let source = container(bytes)?;
        let binary = source.bin.ok_or("Missing prepared GLB buffer")?;
        let layout: Layout =
            serde_json::from_slice(&source.json).map_err(|_| "Invalid prepared GLB layout")?;
        let [position, _, _, _, index] = layout.accessors;
        let vertices = position.count;
        let indices = index.count;
        let size = vertices
            .checked_mul(VERTEX_STRIDE)
            .and_then(|n| n.checked_add(indices.checked_mul(4)?));
        if size != Some(binary.len()) || vertices == 0 || indices == 0 || indices % 3 != 0 {
            return Err("Invalid prepared GLB buffer size".into());
        }
        scene.add_mesh(
            name,
            vertices,
            indices,
            position.min.ok_or("Missing GLB minimum")?,
            position.max.ok_or("Missing GLB maximum")?,
        );
        scene.binary.extend_from_slice(&binary);
    }
    scene.finish()
}
