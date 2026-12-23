use super::{convert_to_glb, prepare_upload, roblox_bounds, MeshBounds};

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
        let primitive = mesh.primitives().next().expect("triangle");
        let reader = primitive.reader(|_| glb.blob.as_deref());
        let actual = reader.read_positions().expect("positions").collect::<Vec<_>>();
        assert_eq!(actual, expected, "{version}, centered={normalize}, skinned={skinned}");
        assert_eq!(
            reader.read_normals().expect("normals").collect::<Vec<_>>(),
            normals,
            "{version}"
        );
        assert_eq!(
            reader.read_indices().expect("indices").into_u32().collect::<Vec<_>>(),
            [2, 0, 1]
        );
        assert_eq!(reader.read_tex_coords(0).expect("UVs").into_f32().collect::<Vec<_>>(), UVS);
        assert_eq!(
            reader.read_colors(0).expect("colors").into_rgba_u8().collect::<Vec<_>>(),
            COLORS
        );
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
