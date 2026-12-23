use super::asset_id_from_content;
use rbx_dom_weak::{types::Variant, ustr, Instance};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ModelMesh {
    pub name: String,
    pub mesh_id: String,
    pub texture_id: Option<String>,
}

fn content_id(instance: &Instance, properties: &[&str]) -> Option<String> {
    properties.iter().find_map(|property| {
        let uri = match instance.properties.get(&ustr(property))? {
            Variant::Content(value) => value.as_uri()?,
            Variant::ContentId(value) => value.as_str(),
            Variant::String(value) => value.as_str(),
            _ => return None,
        };
        asset_id_from_content(uri)
    })
}

/// Roblox can reorder MeshParts or reuse an ID for several instances. Match
/// each named GLB node to a part before filling in any unnamed nodes.
pub(super) fn model_meshes(
    bytes: &[u8],
    expected_names: &[String],
) -> Result<Vec<ModelMesh>, String> {
    let dom = if bytes.starts_with(b"<roblox!") {
        rbx_binary::from_reader(bytes).map_err(|_| "Could not parse uploaded binary model")?
    } else {
        rbx_xml::from_reader(bytes, rbx_xml::DecodeOptions::new())
            .map_err(|_| "Could not parse uploaded XML model")?
    };
    let mut meshes = Vec::new();
    for part in dom.descendants().filter(|part| part.class.as_str() == "MeshPart") {
        let mesh_id = content_id(part, &["MeshContent", "MeshId"])
            .ok_or_else(|| format!("Uploaded MeshPart {:?} has no mesh ID yet", part.name))?;
        let texture_id =
            content_id(part, &["TextureContent", "TextureID", "TextureId"]).or_else(|| {
                part.children()
                    .iter()
                    .filter_map(|id| dom.get_by_ref(*id))
                    .filter(|child| child.class.as_str() == "SurfaceAppearance")
                    .find_map(|child| content_id(child, &["ColorMapContent", "ColorMap"]))
            });
        meshes.push(ModelMesh { name: part.name.clone(), mesh_id, texture_id });
    }
    if meshes.is_empty() {
        return Err("Uploaded Model has no MeshPart mesh ID yet".into());
    }
    if expected_names.is_empty() {
        return Ok(meshes);
    }
    if meshes.len() != expected_names.len() {
        return Err(format!(
            "Uploaded Model has {} MeshParts for {} GLB nodes",
            meshes.len(),
            expected_names.len()
        ));
    }
    if let [name] = expected_names {
        if !name.is_empty() {
            meshes[0].name.clone_from(name);
        }
        return Ok(meshes);
    }

    let mut slots = HashMap::new();
    let mut unnamed = Vec::new();
    for (index, name) in expected_names.iter().enumerate() {
        if name.is_empty() {
            unnamed.push(index);
        } else if slots.insert(name.as_str(), index).is_some() {
            return Err(format!("Cannot resolve duplicate GLB node name {name:?}"));
        }
    }
    let mut unnamed = unnamed.into_iter();
    let mut ordered = vec![None; meshes.len()];
    for mesh in meshes {
        let index =
            slots.get(mesh.name.as_str()).copied().or_else(|| unnamed.next()).ok_or_else(|| {
                format!("Unexpected MeshPart name {:?} in uploaded Model", mesh.name)
            })?;
        if ordered[index].is_some() {
            return Err(format!("Ambiguous MeshPart name {:?} in uploaded Model", mesh.name));
        }
        ordered[index] = Some(mesh);
    }
    Ok(ordered.into_iter().flatten().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_dom_weak::{types::ContentId, InstanceBuilder, WeakDom};
    use serde_json::json;

    fn part(name: &str, id: &str) -> InstanceBuilder {
        InstanceBuilder::new("MeshPart")
            .with_name(name)
            .with_property("MeshId", ContentId::from(format!("rbxassetid://{id}")))
    }

    fn model(parts: Vec<InstanceBuilder>, binary: bool) -> Vec<u8> {
        let dom = WeakDom::new(
            InstanceBuilder::new("DataModel")
                .with_child(InstanceBuilder::new("Model").with_children(parts)),
        );
        let mut bytes = Vec::new();
        if binary {
            rbx_binary::to_writer(&mut bytes, &dom, dom.root().children()).expect("binary");
        } else {
            rbx_xml::to_writer_default(&mut bytes, &dom, dom.root().children()).expect("xml");
        }
        bytes
    }

    #[test]
    fn xml_and_binary_match_node_names_even_for_shared_ids() {
        for binary in [true, false] {
            let bytes = model(
                vec![
                    part("Right", "102").with_property(
                        "TextureID",
                        ContentId::from("https://www.roblox.com/asset/?id=203"),
                    ),
                    part("Body", "101"),
                    part("Left", "102").with_child(
                        InstanceBuilder::new("SurfaceAppearance")
                            .with_property("ColorMap", ContentId::from("rbxassetid://202")),
                    ),
                ],
                binary,
            );
            let names = ["Body".into(), "Left".into(), "Right".into()];
            let meshes = model_meshes(&bytes, &names).expect("resolved");
            let expected = json!([
                {"name": "Body", "meshId": "101", "textureId": null},
                {"name": "Left", "meshId": "102", "textureId": "202"},
                {"name": "Right", "meshId": "102", "textureId": "203"}
            ]);
            assert_eq!(json!(meshes), expected);
            assert_eq!(serde_json::from_value::<Vec<ModelMesh>>(expected).expect("cached"), meshes);
        }
    }

    #[test]
    fn missing_or_ambiguous_parts_are_never_paired_by_position() {
        let names = ["A".into(), "B".into()];
        for parts in [
            vec![part("A", "11")],
            vec![part("A", "11"), part("B", "0")],
            vec![part("A", "11"), part("A", "22")],
            vec![part("B", "11"), part("X", "22")],
        ] {
            assert!(model_meshes(&model(parts, false), &names).is_err());
        }
        let bytes = model(vec![part("A", "11"), part("B", "22")], false);
        assert!(model_meshes(&bytes, &["A".into(), "A".into()]).is_err());
        let meshes = model_meshes(&bytes, &[String::new(), "A".into()]).expect("unnamed");
        assert_eq!(meshes[0].name, "B");
        assert_eq!(meshes[1].mesh_id, "11");
    }

    #[test]
    fn single_node_keeps_source_name_and_non_glb_keeps_imported_name() {
        let bytes = model(vec![part("Imported", "123")], true);
        assert_eq!(model_meshes(&bytes, &["Source".into()]).expect("GLB")[0].name, "Source");
        assert_eq!(model_meshes(&bytes, &[]).expect("legacy")[0].name, "Imported");
    }
}
