//! Local Roblox animation clips for `publish_assets`/`publish_folder`.
//!
//! A clip file must contain exactly one root `KeyframeSequence` or
//! `CurveAnimation`. Binary `.rbxm` clips are uploaded byte-for-byte, so
//! `Loop`, `Priority` and every keyframe stay exactly as exported. XML
//! `.rbxmx` clips are re-encoded as binary (Roblox's canonical model format)
//! and the result is decoded again to prove that the clip did not change.

use rbx_dom_weak::types::{Ref, Variant};
use rbx_dom_weak::{ustr, Instance, WeakDom};
use serde::Serialize;

const CLIP_CLASSES: [&str; 2] = ["KeyframeSequence", "CurveAnimation"];
const CURVE_CLASSES: [&str; 4] =
    ["FloatCurve", "Vector3Curve", "EulerRotationCurve", "RotationCurve"];

/// Clip metadata reported by dry runs and publish results.
#[derive(Clone, Debug, PartialEq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct AnimationInfo {
    /// `KeyframeSequence` or `CurveAnimation`.
    pub class_name: String,
    /// Name of the clip instance inside the file.
    pub clip_name: String,
    /// `Loop` as Roblox will import it (the class default when not stored).
    #[serde(rename = "loop")]
    pub looped: Option<bool>,
    /// `Priority` enum item name, for example `Idle` or `Action`.
    pub priority: Option<String>,
    /// Keyframe count of a `KeyframeSequence`.
    pub keyframes: Option<u32>,
    /// Curve count of a `CurveAnimation`.
    pub curves: Option<u32>,
    /// Time of the last keyframe, in seconds.
    pub duration_seconds: Option<f64>,
    /// `binary` or `xml`.
    pub source_format: String,
    /// Whether an XML clip was re-encoded as binary before upload.
    pub converted_to_binary: bool,
}

pub struct PreparedAnimation {
    /// Bytes to upload: the original binary file or the verified conversion.
    pub bytes: Vec<u8>,
    pub info: AnimationInfo,
    pub warnings: Vec<String>,
}

/// Cheap content probe used to auto-detect clips while listing folders.
pub fn is_animation_clip(bytes: &[u8]) -> bool {
    decode(bytes).is_ok_and(|dom| describe(&dom, "binary").is_ok())
}

pub fn prepare(bytes: &[u8]) -> Result<PreparedAnimation, String> {
    let binary = bytes.starts_with(b"<roblox!");
    let dom = decode(bytes)?;
    let source = describe(&dom, if binary { "binary" } else { "xml" })?;
    let mut warnings = source.warnings;
    let mut info = source.info;
    if binary {
        return Ok(PreparedAnimation { bytes: bytes.to_vec(), info, warnings });
    }
    let mut converted = Vec::new();
    rbx_binary::to_writer(&mut converted, &dom, dom.root().children())
        .map_err(|error| format!("Could not convert the XML animation to binary .rbxm: {error}"))?;
    let check = describe(
        &decode(&converted)
            .map_err(|_| "The XML animation could not be converted to binary .rbxm")?,
        "xml",
    )?;
    if check.info != info || check.instances != source.instances {
        return Err("Converting the XML animation to binary would change the clip; export it from Studio as a binary .rbxm".into());
    }
    info.converted_to_binary = true;
    warnings.push("XML clip re-encoded as binary .rbxm for upload; Loop, Priority and keyframes were verified after conversion".into());
    Ok(PreparedAnimation { bytes: converted, info, warnings })
}

fn decode(bytes: &[u8]) -> Result<WeakDom, String> {
    if bytes.starts_with(b"<roblox!") {
        return rbx_binary::from_reader(bytes)
            .map_err(|error| format!("Invalid binary Roblox model: {error}"));
    }
    let text = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let start = text.iter().position(|byte| !byte.is_ascii_whitespace()).unwrap_or(text.len());
    if !(text[start..].starts_with(b"<roblox") || text[start..].starts_with(b"<?xml")) {
        return Err("The file is not a Roblox binary (.rbxm) or XML (.rbxmx) model".into());
    }
    rbx_xml::from_reader(
        bytes,
        rbx_xml::DecodeOptions::new()
            .property_behavior(rbx_xml::DecodePropertyBehavior::ReadUnknown),
    )
    .map_err(|error| format!("Invalid XML Roblox model: {error}"))
}

struct Description {
    info: AnimationInfo,
    instances: usize,
    warnings: Vec<String>,
}

fn describe(dom: &WeakDom, source_format: &str) -> Result<Description, String> {
    let root = clip_root(dom)?;
    let clip = dom.get_by_ref(root).ok_or("Invalid model tree")?;
    let class_name = clip.class.as_str();
    let subtree = subtree(dom, root);
    let mut warnings = Vec::new();
    let (keyframes, curves, duration_seconds) = if class_name == "KeyframeSequence" {
        let frames: Vec<&Instance> = clip
            .children()
            .iter()
            .filter_map(|referent| dom.get_by_ref(*referent))
            .filter(|instance| instance.class.as_str() == "Keyframe")
            .collect();
        if frames.is_empty() {
            return Err(format!("KeyframeSequence \"{}\" has no Keyframe children", clip.name));
        }
        let duration = frames
            .iter()
            .filter_map(|frame| match frame.properties.get(&ustr("Time")) {
                Some(Variant::Float32(time)) => Some(f64::from(*time)),
                Some(Variant::Float64(time)) => Some(*time),
                _ => None,
            })
            .reduce(f64::max);
        (Some(u32::try_from(frames.len()).unwrap_or(u32::MAX)), None, duration)
    } else {
        let curves = subtree
            .iter()
            .filter_map(|referent| dom.get_by_ref(*referent))
            .filter(|instance| CURVE_CLASSES.contains(&instance.class.as_str()))
            .count();
        if curves == 0 {
            return Err(format!("CurveAnimation \"{}\" has no animation curves", clip.name));
        }
        (None, Some(u32::try_from(curves).unwrap_or(u32::MAX)), None)
    };
    let looped = match property(clip, "Loop", &mut warnings) {
        Some(Variant::Bool(value)) => Some(*value),
        _ => None,
    };
    let priority =
        property(clip, "Priority", &mut warnings).and_then(enum_value).map(priority_name);
    if looped.is_none() {
        warnings.push("Loop could not be read; Roblox will apply its own default".into());
    }
    if priority.is_none() {
        warnings.push("Priority could not be read; Roblox will apply its own default".into());
    }
    Ok(Description {
        info: AnimationInfo {
            class_name: class_name.into(),
            clip_name: clip.name.clone(),
            looped,
            priority,
            keyframes,
            curves,
            duration_seconds,
            source_format: source_format.into(),
            converted_to_binary: false,
        },
        instances: subtree.len(),
        warnings,
    })
}

fn clip_root(dom: &WeakDom) -> Result<Ref, String> {
    let roots = dom.root().children();
    let [root] = roots else {
        return Err(if roots.is_empty() {
            "The file contains no instances; export one KeyframeSequence or CurveAnimation".into()
        } else {
            format!("The file contains {} root instances; export exactly one KeyframeSequence or CurveAnimation per file", roots.len())
        });
    };
    let instance = dom.get_by_ref(*root).ok_or("Invalid model tree")?;
    if CLIP_CLASSES.contains(&instance.class.as_str()) {
        return Ok(*root);
    }
    let nested = dom
        .descendants()
        .filter(|instance| CLIP_CLASSES.contains(&instance.class.as_str()))
        .count();
    Err(format!(
        "The root instance is {} \"{}\", not a KeyframeSequence or CurveAnimation{}",
        instance.class,
        instance.name,
        if nested > 0 { "; export the clip itself instead of its container" } else { "" }
    ))
}

fn subtree(dom: &WeakDom, root: Ref) -> Vec<Ref> {
    let mut refs = Vec::new();
    let mut pending = vec![root];
    while let Some(referent) = pending.pop() {
        if let Some(instance) = dom.get_by_ref(referent) {
            refs.push(referent);
            pending.extend(instance.children().iter().copied());
        }
    }
    refs
}

/// Stored property, or the reflection default Roblox applies when it is absent.
fn property<'a>(clip: &'a Instance, name: &str, warnings: &mut Vec<String>) -> Option<&'a Variant> {
    if let Some(value) = clip.properties.get(&ustr(name)) {
        return Some(value);
    }
    let database = rbx_reflection_database::get().ok()?;
    let value = database.find_default_property(database.classes.get(clip.class.as_str())?, name)?;
    warnings.push(format!(
        "{name} is not stored in this file; Roblox applies the {} default",
        clip.class
    ));
    Some(value)
}

fn enum_value(value: &Variant) -> Option<u32> {
    match value {
        Variant::Enum(value) => Some(value.to_u32()),
        Variant::EnumItem(item) => Some(item.value),
        Variant::Int32(value) => u32::try_from(*value).ok(),
        _ => None,
    }
}

fn priority_name(value: u32) -> String {
    const KNOWN: [(u32, &str); 7] = [
        (0, "Idle"),
        (1, "Movement"),
        (2, "Action"),
        (3, "Action2"),
        (4, "Action3"),
        (5, "Action4"),
        (1000, "Core"),
    ];
    KNOWN
        .iter()
        .find(|(known, _)| *known == value)
        .map(|(_, name)| (*name).to_owned())
        .or_else(|| {
            rbx_reflection_database::get()
                .ok()?
                .enums
                .get("AnimationPriority")?
                .items
                .iter()
                .find(|(_, item)| **item == value)
                .map(|(name, _)| (*name).to_owned())
        })
        .unwrap_or_else(|| format!("Unknown({value})"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_dom_weak::types::Enum;
    use rbx_dom_weak::InstanceBuilder;

    fn clip(builder: InstanceBuilder) -> WeakDom {
        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        dom.insert(dom.root_ref(), builder);
        dom
    }

    fn keyframe(time: f32) -> InstanceBuilder {
        InstanceBuilder::new("Keyframe").with_property("Time", time).with_child(
            InstanceBuilder::new("Pose")
                .with_name("HumanoidRootPart")
                .with_child(InstanceBuilder::new("Pose").with_name("LowerTorso")),
        )
    }

    fn idle() -> WeakDom {
        clip(
            InstanceBuilder::new("KeyframeSequence")
                .with_name("Goku Idle")
                .with_property("Loop", true)
                .with_property("Priority", Enum::from_u32(0))
                .with_children([keyframe(0.0), keyframe(1.5), keyframe(0.75)]),
        )
    }

    fn binary(dom: &WeakDom) -> Vec<u8> {
        let mut bytes = Vec::new();
        rbx_binary::to_writer(&mut bytes, dom, dom.root().children()).expect("binary");
        bytes
    }

    #[test]
    fn binary_clips_upload_byte_for_byte_with_loop_and_priority() {
        let bytes = binary(&idle());
        let prepared = prepare(&bytes).expect("binary clip");
        assert_eq!(prepared.bytes, bytes);
        assert_eq!(prepared.info.class_name, "KeyframeSequence");
        assert_eq!(prepared.info.clip_name, "Goku Idle");
        assert_eq!(prepared.info.looped, Some(true));
        assert_eq!(prepared.info.priority.as_deref(), Some("Idle"));
        assert_eq!(prepared.info.keyframes, Some(3));
        assert_eq!(prepared.info.duration_seconds, Some(1.5));
        assert_eq!(prepared.info.source_format, "binary");
        assert!(!prepared.info.converted_to_binary);
        assert!(prepared.warnings.is_empty());
        assert!(is_animation_clip(&bytes));
    }

    #[test]
    fn xml_clips_are_converted_to_verified_binary() {
        let dom = idle();
        let mut xml = Vec::new();
        rbx_xml::to_writer_default(&mut xml, &dom, dom.root().children()).expect("xml");
        let prepared = prepare(&xml).expect("xml clip");
        assert!(prepared.bytes.starts_with(b"<roblox!"));
        assert_eq!(prepared.info.source_format, "xml");
        assert!(prepared.info.converted_to_binary);
        assert_eq!(prepared.info.looped, Some(true));
        assert_eq!(prepared.info.priority.as_deref(), Some("Idle"));
        let uploaded = prepare(&prepared.bytes).expect("converted clip");
        assert_eq!(uploaded.info.keyframes, Some(3));
        assert_eq!(uploaded.info.looped, Some(true));
        assert_eq!(uploaded.info.priority.as_deref(), Some("Idle"));
    }

    #[test]
    fn curve_animations_are_accepted() {
        let dom = clip(
            InstanceBuilder::new("CurveAnimation")
                .with_property("Loop", false)
                .with_property("Priority", Enum::from_u32(2))
                .with_child(
                    InstanceBuilder::new("Folder")
                        .with_child(InstanceBuilder::new("Vector3Curve").with_name("Position")),
                ),
        );
        let prepared = prepare(&binary(&dom)).expect("curve clip");
        assert_eq!(prepared.info.class_name, "CurveAnimation");
        assert_eq!(prepared.info.curves, Some(1));
        assert_eq!(prepared.info.keyframes, None);
        assert_eq!(prepared.info.looped, Some(false));
        assert_eq!(prepared.info.priority.as_deref(), Some("Action"));
    }

    #[test]
    fn non_clip_models_are_rejected_with_actionable_errors() {
        let model = clip(InstanceBuilder::new("Model").with_name("Rig"));
        assert!(prepare(&binary(&model)).err().expect("model").contains("Model \"Rig\""));
        let wrapped = clip(
            InstanceBuilder::new("Folder")
                .with_child(InstanceBuilder::new("KeyframeSequence").with_child(keyframe(0.0))),
        );
        assert!(prepare(&binary(&wrapped))
            .err()
            .expect("wrapped")
            .contains("instead of its container"));
        let mut two = idle();
        two.insert(two.root_ref(), InstanceBuilder::new("KeyframeSequence"));
        assert!(prepare(&binary(&two)).err().expect("two roots").contains("2 root instances"));
        let empty = clip(InstanceBuilder::new("KeyframeSequence").with_name("Empty"));
        assert!(prepare(&binary(&empty)).err().expect("empty").contains("no Keyframe"));
        assert!(prepare(b"not a model").is_err());
        assert!(!is_animation_clip(&binary(&model)));
    }

    #[test]
    fn missing_properties_report_the_roblox_default() {
        let dom = clip(InstanceBuilder::new("KeyframeSequence").with_child(keyframe(0.0)));
        let mut xml = Vec::new();
        rbx_xml::to_writer_default(&mut xml, &dom, dom.root().children()).expect("xml");
        let prepared = prepare(&xml).expect("clip without Loop");
        assert!(prepared.info.looped.is_some());
        assert!(prepared.info.priority.is_some());
        assert!(prepared.warnings.iter().any(|warning| warning.starts_with("Loop is not stored")));
    }

    #[test]
    fn priorities_use_roblox_enum_names() {
        assert_eq!(priority_name(0), "Idle");
        assert_eq!(priority_name(5), "Action4");
        assert_eq!(priority_name(1000), "Core");
    }
}
