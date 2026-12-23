use super::{
    bundle_glbs, convert_to_glb, glb_node_names, prepare_upload, roblox_bounds, MeshBounds,
};

type Triangle = [[f32; 3]; 3];
const POSITIONS: Triangle = [[2.0, 3.0, 4.0], [8.0, 7.0, 6.0], [4.0, 9.0, 12.0]];
const NORMALS: Triangle = [[0.6, 0.0, 0.8], [0.0, -0.8, 0.6], [-0.8, 0.6, 0.0]];
const UVS: [[f32; 2]; 3] = [[0.25, 0.75], [0.5, 0.0], [1.0, 0.25]];
const COLORS: [[u8; 4]; 3] = [[17, 32, 64, 255], [9, 8, 7, 128], [60, 30, 15, 240]];

pub(crate) fn binary_mesh(version: &str, skinned: bool) -> Vec<u8> {
    let mut vertices = Vec::new();
    for i in 0..3 {
        let values = POSITIONS[i].into_iter().chain(NORMALS[i]).chain(UVS[i]);
        vertices.extend(values.flat_map(f32::to_le_bytes));
        vertices.extend([127, 127, 127, 0]);
        vertices.extend(COLORS[i]);
    }

    let mut data = format!("version {version}\n").into_bytes();
    match version {
        "2.00" | "3.00" | "3.01" => {
            if version == "2.00" {
                data.extend([12, 0, 40, 12]);
            } else {
                data.extend([16, 0, 40, 12, 4, 0, 0, 0]);
            }
            data.extend(3u32.to_le_bytes());
            data.extend(1u32.to_le_bytes());
            data.extend(vertices);
        }
        "4.00" | "4.01" | "5.00" => {
            let header_size = if version == "5.00" { 32 } else { 24 };
            data.extend([header_size, 0, 4, 0]);
            data.extend(3u32.to_le_bytes());
            data.extend(2u32.to_le_bytes());
            data.extend(3u16.to_le_bytes());
            data.extend(u16::from(skinned).to_le_bytes());
            data.extend((5 * u32::from(skinned)).to_le_bytes());
            data.extend([0, 0, 1, 0]);
            if version == "5.00" {
                data.extend([0; 8]);
            }
            data.extend(vertices);
            if skinned {
                data.extend([0, 0, 0, 0, 255, 0, 0, 0].repeat(3));
            }
        }
        "6.00" | "7.00" => {
            data.extend(b"COREMESH");
            data.extend(1u32.to_le_bytes());
            data.extend((4 + vertices.len() as u32 + 4 + 12).to_le_bytes());
            data.extend(3u32.to_le_bytes());
            data.extend(vertices);
            data.extend(1u32.to_le_bytes());
        }
        _ => panic!("unknown fixture version {version}"),
    }
    data.extend([2u32, 0, 1].into_iter().flat_map(u32::to_le_bytes));
    if matches!(version, "4.00" | "4.01" | "5.00") {
        // Only the lower LOD has reversed winding.
        data.extend([0u32, 2, 1].into_iter().flat_map(u32::to_le_bytes));
        data.extend([0u32, 1, 2].into_iter().flat_map(u32::to_le_bytes));
    }
    if skinned {
        data.extend([0; 4]);
        data.extend([255; 4]);
        let root = [1.0f32, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0];
        data.extend(root.into_iter().flat_map(f32::to_le_bytes));
        data.extend(b"root\0");
    }
    data
}

fn check_upload(
    version: &str,
    skinned: bool,
    positions: Triangle,
    centered: Triangle,
    normals: Triangle,
) {
    let data = binary_mesh(version, skinned);
    let source = MeshBounds::from_positions(POSITIONS.map(|p| p.map(f64::from))).expect("source");
    assert_eq!(roblox_bounds(&data).expect("raw bounds"), source, "{version}");
    let converted = convert_to_glb(&data, "mesh").expect("direct conversion");
    for (normalize, expected) in [(false, positions), (true, centered)] {
        let prepared = prepare_upload(&data, "mesh", normalize).expect("mesh upload");
        assert_eq!(prepared.source_bounds, source, "{version}");
        assert_eq!(prepared.axis_conversion.contains("180°"), matches!(version, "4.00" | "4.01"));
        if !normalize {
            assert_eq!(converted, prepared.bytes, "{version}");
        }
        let bounds =
            MeshBounds::from_positions(expected.map(|p| p.map(f64::from))).expect("bounds");
        assert_eq!(prepared.bounds, bounds, "{version}");
        let glb = gltf::Gltf::from_slice(&prepared.bytes).expect("GLB");
        let mesh = glb.meshes().next().expect("mesh");
        check_triangle(&glb, mesh, expected, normals);
    }
}

#[track_caller]
fn check_triangle(glb: &gltf::Gltf, mesh: gltf::Mesh<'_>, positions: Triangle, normals: Triangle) {
    let primitive = mesh.primitives().next().expect("triangle");
    let reader = primitive.reader(|_| glb.blob.as_deref());
    assert_eq!(reader.read_positions().expect("positions").collect::<Vec<_>>(), positions);
    assert_eq!(reader.read_normals().expect("normals").collect::<Vec<_>>(), normals);
    assert_eq!(reader.read_indices().expect("indices").into_u32().collect::<Vec<_>>(), [2, 0, 1]);
    assert_eq!(reader.read_tex_coords(0).expect("UVs").into_f32().collect::<Vec<_>>(), UVS);
    assert_eq!(reader.read_colors(0).expect("colors").into_rgba_u8().collect::<Vec<_>>(), COLORS);
}

#[test]
fn bundles_keep_each_mesh_orientation_and_vertex_attributes() {
    for normalize in [false, true] {
        let v4 = prepare_upload(&binary_mesh("4.01", true), "mesh", normalize).expect("v4");
        let v5 = prepare_upload(&binary_mesh("5.00", false), "mesh", normalize).expect("v5");
        let bytes = bundle_glbs(&[("Left", &v4.bytes), ("Right", &v5.bytes)]).expect("bundle");
        assert_eq!(glb_node_names(&bytes).expect("names"), ["Left", "Right"]);
        let glb = gltf::Gltf::from_slice(&bytes).expect("GLB");
        let scene = glb.default_scene().expect("scene");
        let mut nodes = scene.nodes();
        let left = nodes.next().expect("Left").mesh().expect("left mesh");
        let right = nodes.next().expect("Right").mesh().expect("right mesh");
        assert!(nodes.next().is_none());
        let positions = if normalize {
            POSITIONS.map(|[x, y, z]| [x - 5.0, y - 6.0, z - 8.0])
        } else {
            POSITIONS
        };
        let rotate = |[x, y, z]: [f32; 3]| [-x, y, -z];
        check_triangle(&glb, left, positions.map(rotate), NORMALS.map(rotate));
        check_triangle(&glb, right, positions, NORMALS);
    }
}

#[test]
fn bundles_reject_ambiguous_names_and_malformed_parts() {
    let mut bytes = convert_to_glb(&binary_mesh("2.00", false), "mesh").expect("fixture");
    assert!(bundle_glbs(&[]).is_err());
    assert!(bundle_glbs(&[(" ", &bytes)]).is_err());
    assert!(bundle_glbs(&[("A", &bytes), ("A", &bytes)]).is_err());
    bytes[8..12].fill(0);
    assert!(bundle_glbs(&[("A", &bytes)]).is_err());
    assert!(glb_node_names(&bytes).is_err());
}

#[test]
fn glb_scene_order_and_named_instances_survive_normalization() {
    use serde_json::json;

    let single = convert_to_glb(&binary_mesh("5.00", false), "mesh").expect("fixture");
    let mut container = gltf::binary::Glb::from_slice(&single).expect("GLB");
    let mut document: serde_json::Value = serde_json::from_slice(&container.json).expect("JSON");
    document["scene"] = json!(1);
    document["scenes"] = json!([{"nodes":[0]}, {"nodes":[3, 1]}]);
    document["nodes"] = json!([
        {"name":"Unused", "mesh":0},
        {"name":"Right", "mesh":0, "translation":[10, 0, 0]},
        {"mesh":0},
        {"name":"Parent", "children":[4, 2]},
        {"name":"Left", "mesh":0, "translation":[-10, 0, 0]}
    ]);
    container.json = serde_json::to_vec(&document).expect("JSON").into();
    let bytes = container.to_vec().expect("GLB");
    let names = ["Left", "", "Right"];
    assert_eq!(glb_node_names(&bytes).expect("source names"), names);
    let raw = prepare_upload(&bytes, "glb", false).expect("raw");
    assert_eq!(raw.bytes, bytes);
    let centered = prepare_upload(&bytes, "glb", true).expect("normalized");
    assert_eq!(glb_node_names(&centered.bytes).expect("normalized names"), names);
    assert_eq!(centered.bounds.center, [0.0; 3].into());
    assert_eq!(centered.bounds.size, [26.0, 6.0, 8.0].into());
    assert_eq!(super::gltf_bounds(&centered.bytes).expect("encoded bounds"), centered.bounds);
    let glb = gltf::Gltf::from_slice(&centered.bytes).expect("normalized GLB");
    for (node, expected_min_x) in glb.default_scene().expect("scene").nodes().zip([-13., -3., 7.]) {
        let mesh = node.mesh().expect("mesh");
        let primitive = mesh.primitives().next().expect("triangle");
        let positions =
            primitive.reader(|_| glb.blob.as_deref()).read_positions().expect("positions");
        let min_x = positions.map(|p| p[0]).fold(f32::INFINITY, f32::min);
        assert!((min_x - expected_min_x).abs() < 0.00001);
    }
}

#[test]
fn v4_upload_rotates_positions_and_normals_half_a_turn_around_y() {
    let rotated = [[-2.0, 3.0, -4.0], [-8.0, 7.0, -6.0], [-4.0, 9.0, -12.0]];
    let centered = [[3.0, -3.0, 4.0], [-3.0, 1.0, 2.0], [1.0, 3.0, -4.0]];
    let normals = [[-0.6, 0.0, -0.8], [0.0, -0.8, -0.6], [0.8, 0.6, 0.0]];
    for version in ["4.00", "4.01"] {
        for skinned in [false, true] {
            check_upload(version, skinned, rotated, centered, normals);
        }
    }
}

#[test]
fn other_roblox_mesh_versions_keep_their_orientation() {
    let centered = [[-3.0, -3.0, -4.0], [3.0, 1.0, -2.0], [-1.0, 3.0, 4.0]];
    for version in ["2.00", "3.00", "3.01", "5.00", "6.00", "7.00"] {
        check_upload(version, false, POSITIONS, centered, NORMALS);
    }
    check_upload("5.00", true, POSITIONS, centered, NORMALS);
}
