use super::read::{component_value, parse_component_kind, required_string};
use crate::scene_edit::{Component, ComponentKind, NewObject};
use crate::state::EditorState;
use engine_files::VirtualPath;
use engine_mcp::{Permission, ToolSpec};
use engine_scene::{
    AcousticProbesComponent, AcousticShapeComponent, AnimatorComponent, AudioSourceComponent,
    AudioZoneComponent, CameraComponent, CharacterControllerComponent, ColliderComponent,
    DirectionalLightComponent, EnvironmentComponent, JointComponent, LodGroup, MeshRenderer,
    NetworkIdentityComponent, NetworkTransformComponent, ParamValue, ParticleEmitterComponent,
    PointLightComponent, RigidBodyComponent, SceneTransform, SpotLightComponent,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

pub(super) fn tool_specs() -> Vec<ToolSpec> {
    let mut tools = Vec::new();
    tools.push(ToolSpec::new(
        "select_objects",
        "Replace the current selection with the listed scene object ids.",
        json!({"type":"object","properties":{"ids":{"type":"array","items":{"type":"string"}}},"required":["ids"],"additionalProperties":false}),
        Permission::EditScene,
    ));
    tools.push(ToolSpec::new(
        "create_object",
        "Create one scene object. Mesh and prefab kinds require their respective asset path. A projector is a shadowed spot light with a projector component.",
        json!({"type":"object","properties":{"kind":{"type":"string","enum":["empty","camera","directional_light","point_light","reflection_probe","spot_light","projector","environment","volumetric_fog","mesh","prefab"]},"parent":{"type":["string","null"]},"position":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3},"model":{"type":"string"},"prefab":{"type":"string"}},"required":["kind"],"additionalProperties":false}),
        Permission::EditScene,
    ));
    tools.push(ToolSpec::new(
        "delete_objects",
        "Delete the listed objects and their descendants in one undoable scene edit.",
        json!({"type":"object","properties":{"ids":{"type":"array","items":{"type":"string"},"minItems":1}},"required":["ids"],"additionalProperties":false}),
        Permission::EditScene,
    ));
    tools.push(ToolSpec::new(
        "duplicate_objects",
        "Duplicate the listed objects, or the current selection when ids is omitted.",
        json!({"type":"object","properties":{"ids":{"type":"array","items":{"type":"string"}}},"additionalProperties":false}),
        Permission::EditScene,
    ));
    tools.push(ToolSpec::new(
        "set_parent",
        "Set an object's parent; pass null to make it a root object.",
        json!({"type":"object","properties":{"id":{"type":"string"},"parent":{"type":["string","null"]}},"required":["id","parent"],"additionalProperties":false}),
        Permission::EditScene,
    ));
    for name in ["rename_object", "change_id"] {
        tools.push(ToolSpec::new(
            name,
            "Change an object's id and update references.",
            json!({"type":"object","properties":{"id":{"type":"string"},"new_id":{"type":"string"}},"required":["id","new_id"],"additionalProperties":false}),
            Permission::EditScene,
        ));
    }
    tools.push(ToolSpec::new(
        "set_transform",
        "Replace an object's transform. Axes of `position` equal to the f32 value read back keep their precise part; pass `position_parts` {sector:[i32;3], offset:[f32;3]} instead of `position` to set exact coordinates (axis = sector * 1024 m + offset, offset in [-512, 512)).",
        json!({"type":"object","properties":{"id":{"type":"string"},"transform":{"type":"object"}},"required":["id","transform"],"additionalProperties":false}),
        Permission::EditScene,
    ));
    tools.push(ToolSpec::new(
        "set_component",
        "Merge component JSON over its current value by default, validate, and store one undoable edit. Setting a projector adds a spot_light when the object has none. A projector takes one source: image (PNG) or video (MP4, M4V, MOV; loop and playing default to true). To switch the source, set the other field to null in the same call.",
        json!({"type":"object","properties":{"id":{"type":"string"},"kind":{"type":"string","enum":["transform","terrain","camera","mesh_renderer","lod_group","directional_light","point_light","decal","reflection_probe","spot_light","projector","environment","collider","rigid_body","character_controller","player_controller","npc_controller","vision","hearing","joint","audio_source","audio_zone","acoustic_shape","acoustic_probes","animator","particle_emitter","volumetric_fog","network_identity","network_transform","ui_canvas","spline"]},"value":{"type":"object"},"merge":{"type":"boolean"}},"required":["id","kind","value"],"additionalProperties":false}),
        Permission::EditScene,
    ));
    tools.push(ToolSpec::new(
        "terrain_brush",
        "Apply one undoable terrain stroke in world X/Z coordinates. Validates the entire work budget before editing.",
        json!({"type":"object","properties":{
            "object":{"type":"string"},"tool":{"type":"string","enum":["raise","lower","smooth","flatten","noise","paint_layer","paint_foliage","erase_foliage"]},
            "points":{"type":"array","minItems":1,"maxItems":1024,"items":{"type":"array","items":{"type":"number"},"minItems":2,"maxItems":2}},
            "radius":{"type":"number","minimum":0.1,"maximum":128},"strength":{"type":"number","minimum":0,"maximum":1},
            "hardness":{"type":"number","minimum":0,"maximum":1},"spacing":{"type":"number","minimum":0.05,"maximum":2},
            "target_height":{"type":"number"},"noise_scale":{"type":"number","exclusiveMinimum":0},
            "layer_id":{"type":"integer","minimum":0,"maximum":255},"foliage_type_id":{"type":"integer","minimum":0,"maximum":255},
            "density":{"type":"integer","minimum":1,"maximum":255}
        },"required":["object","tool","points","radius","strength"],"additionalProperties":false}),
        Permission::EditScene,
    ));
    tools.push(ToolSpec::new(
        "remove_component",
        "Remove a component using its scene command and validation rules. Removing a spot_light also removes the projector.",
        json!({"type":"object","properties":{"id":{"type":"string"},"kind":{"type":"string","enum":["terrain","camera","mesh_renderer","lod_group","directional_light","point_light","decal","reflection_probe","spot_light","projector","environment","collider","rigid_body","character_controller","player_controller","npc_controller","vision","hearing","joint","audio_source","audio_zone","acoustic_shape","acoustic_probes","animator","particle_emitter","volumetric_fog","network_identity","network_transform","ui_canvas","spline"]}},"required":["id","kind"],"additionalProperties":false}),
        Permission::EditScene,
    ));
    tools.push(ToolSpec::new(
        "set_script_param",
        "Set a JSON scalar or array parameter on a lite or heavy script attached to an object.",
        json!({"type":"object","properties":{"id":{"type":"string"},"kind":{"type":"string","enum":["lite","heavy"]},"script":{"type":"string"},"param":{"type":"string"},"value":{}},"required":["id","kind","script","param","value"],"additionalProperties":false}),
        Permission::EditScene,
    ));
    tools.push(ToolSpec::new(
        "set_camera_active",
        "Set the active camera through the editor's camera command.",
        json!({"type":"object","properties":{"id":{"type":"string"},"active":{"type":"boolean"}},"required":["id","active"],"additionalProperties":false}),
        Permission::EditScene,
    ));
    tools.push(ToolSpec::new(
        "set_static",
        "Set an own scene object's static flag. Turning it off also clears descendants; children=true marks descendants static too.",
        json!({"type":"object","properties":{"id":{"type":"string"},"static":{"type":"boolean"},"children":{"type":"boolean"}},"required":["id","static"],"additionalProperties":false}),
        Permission::EditScene,
    ));
    for name in ["undo", "redo"] {
        tools.push(ToolSpec::new(
            name,
            "Undo or redo one scene edit.",
            json!({"type":"object","properties":{},"additionalProperties":false}),
            Permission::EditScene,
        ));
    }
    tools
}

pub(super) fn call(
    tool: &str,
    arguments: &Value,
    state: &mut EditorState,
) -> Result<Value, String> {
    require_project(state)?;
    if state.asset_preview() {
        return Err("scene edits are unavailable in asset previews".to_owned());
    }
    if state.is_playing() {
        return Err("scene edits are unavailable during Play".to_owned());
    }
    match tool {
        "select_objects" => select_objects(arguments, state),
        "create_object" => create_object(arguments, state),
        "delete_objects" => delete_objects(arguments, state),
        "duplicate_objects" => duplicate_objects(arguments, state),
        "set_parent" => set_parent(arguments, state),
        "rename_object" | "change_id" => change_id(arguments, state),
        "set_transform" => set_transform(arguments, state),
        "set_component" => set_component(arguments, state),
        "terrain_brush" => terrain_brush(arguments, state),
        "remove_component" => remove_component(arguments, state),
        "set_script_param" => set_script_param(arguments, state),
        "set_camera_active" => set_camera_active(arguments, state),
        "set_static" => set_static(arguments, state),
        "undo" => history(state, false),
        "redo" => history(state, true),
        _ => Err(format!("unknown or unimplemented tool: {tool}")),
    }
}

fn select_objects(arguments: &Value, state: &mut EditorState) -> Result<Value, String> {
    let ids = arguments["ids"]
        .as_array()
        .ok_or_else(|| "ids must be an array".to_owned())?
        .iter()
        .map(|id| {
            id.as_str()
                .map(str::to_owned)
                .ok_or_else(|| "each id must be a string".to_owned())
        })
        .collect::<Result<Vec<_>, _>>()?;
    let scene = scene_mut(state)?;
    for id in &ids {
        if scene.object(id).is_none() {
            return Err(format!("object {id:?} was not found"));
        }
    }
    if let Some(first) = ids.first() {
        scene.select(Some(first));
        for id in &ids[1..] {
            scene.add_to_selection(id);
        }
    } else {
        scene.select(None);
    }
    Ok(json!({"selection": scene.selected_ids()}))
}

fn create_object(arguments: &Value, state: &mut EditorState) -> Result<Value, String> {
    let kind_name = required_string(arguments, "kind")?;
    let position = optional_position(arguments, "position")?
        .unwrap_or([0.0; 3])
        .into();
    let kind = match kind_name {
        "empty" => NewObject::Empty,
        "camera" => NewObject::Camera,
        "directional_light" => NewObject::DirectionalLight,
        "reflection_probe" => NewObject::ReflectionProbe,
        "point_light" => NewObject::PointLight,
        "spot_light" => NewObject::SpotLight,
        "projector" => NewObject::Projector,
        "environment" => NewObject::Environment,
        "volumetric_fog" => NewObject::VolumetricFog,
        "mesh" => NewObject::Mesh(
            VirtualPath::parse(required_string(arguments, "model")?)
                .map_err(|_| "model must be an Assets virtual path".to_owned())?,
            position,
        ),
        "prefab" => NewObject::Prefab(
            VirtualPath::parse(required_string(arguments, "prefab")?)
                .map_err(|_| "prefab must be an Assets virtual path".to_owned())?,
            position,
        ),
        other => return Err(format!("unknown object kind: {other}")),
    };
    let parent = nullable_string(arguments, "parent")?;
    let scene = scene_mut(state)?;
    scene.end_continuous_edit();
    let id = scene.create_object(&kind, parent.as_deref())?;
    Ok(json!({"id": id}))
}

fn delete_objects(arguments: &Value, state: &mut EditorState) -> Result<Value, String> {
    let ids = string_array(arguments, "ids")?;
    let scene = scene_mut(state)?;
    scene.end_continuous_edit();
    scene.delete_objects(&ids)?;
    Ok(json!({"deleted": ids}))
}

fn duplicate_objects(arguments: &Value, state: &mut EditorState) -> Result<Value, String> {
    let ids = optional_string_array(arguments, "ids")?;
    let scene = scene_mut(state)?;
    if let Some(ids) = ids {
        for id in &ids {
            if scene.object(id).is_none() {
                return Err(format!("object {id:?} was not found"));
            }
        }
        if let Some(first) = ids.first() {
            scene.select(Some(first));
            for id in &ids[1..] {
                scene.add_to_selection(id);
            }
        } else {
            scene.select(None);
        }
    }
    scene.end_continuous_edit();
    let duplicated = scene.duplicate_selection()?;
    Ok(json!({"ids": duplicated}))
}

fn set_parent(arguments: &Value, state: &mut EditorState) -> Result<Value, String> {
    let id = required_string(arguments, "id")?;
    let parent = nullable_string(arguments, "parent")?;
    let scene = scene_mut(state)?;
    scene.end_continuous_edit();
    scene.set_parent(id, parent.as_deref())?;
    Ok(json!({"id": id, "parent": parent}))
}

fn change_id(arguments: &Value, state: &mut EditorState) -> Result<Value, String> {
    let id = required_string(arguments, "id")?;
    let new_id = required_string(arguments, "new_id")?;
    let scene = scene_mut(state)?;
    scene.end_continuous_edit();
    scene.change_id(id, new_id)?;
    Ok(json!({"id": new_id}))
}

fn set_transform(arguments: &Value, state: &mut EditorState) -> Result<Value, String> {
    let id = required_string(arguments, "id")?;
    let mut transform: SceneTransform = parse_value(arguments.get("transform"), "transform")?;
    let scene = scene_mut(state)?;
    if has_position(arguments.get("transform")) {
        keep_precise_axes(scene, id, &mut transform);
    }
    scene.end_continuous_edit();
    scene.set_transform(id, transform, None)?;
    Ok(json!({"id": id}))
}

/// Запись содержит координаты `f32` в поле `position`, а не точные `position_parts`.
fn has_position(transform: Option<&Value>) -> bool {
    transform.is_some_and(|transform| transform.get("position").is_some())
}

/// Оси `position`, равные прочитанному через MCP значению `f32`, сохраняют точную позицию.
fn keep_precise_axes(
    scene: &crate::scene_edit::EditorScene,
    id: &str,
    transform: &mut SceneTransform,
) {
    if let Some(object) = scene.object(id) {
        transform.position = object
            .transform
            .position
            .merged(transform.position.to_array());
    }
}

fn set_component(arguments: &Value, state: &mut EditorState) -> Result<Value, String> {
    let id = required_string(arguments, "id")?;
    let kind_name = required_string(arguments, "kind")?;
    let kind = parse_component_kind(kind_name)?;
    let patch = arguments
        .get("value")
        .ok_or_else(|| "value is required".to_owned())?;
    if !patch.is_object() {
        return Err("value must be a JSON object".to_owned());
    }
    let merge = arguments
        .get("merge")
        .map(|value| {
            value
                .as_bool()
                .ok_or_else(|| "merge must be a boolean".to_owned())
        })
        .transpose()?
        .unwrap_or(true);
    let value = {
        let scene = scene_mut(state)?;
        if merge {
            match scene
                .object(id)
                .and_then(|object| Component::read(object, kind))
            {
                Some(current) => {
                    let mut current = component_value(current)?;
                    merge_component_json(kind, &mut current, patch.clone());
                    current
                }
                None => patch.clone(),
            }
        } else {
            patch.clone()
        }
    };
    if matches!(
        kind,
        ComponentKind::PlayerController | ComponentKind::NpcController
    ) && scene_mut(state)?
        .object(id)
        .and_then(|object| Component::read(object, kind))
        .is_none()
    {
        return Err("Create the controller in Hierarchy before editing its settings".into());
    }
    let mut component = component_from_value(kind, value)?;
    if let Component::Transform(transform) = &mut component
        && has_position(Some(patch))
    {
        keep_precise_axes(scene_mut(state)?, id, transform);
    }
    if let Component::Terrain(terrain) = &component {
        let root = state
            .project
            .as_ref()
            .ok_or_else(|| "terrain components require an open project".to_owned())?
            .assets_dir
            .root()
            .to_owned();
        scene_mut(state)?.load_terrain_path(&root, terrain.terrain.as_str())?;
    }
    let scene = scene_mut(state)?;
    scene.end_continuous_edit();
    match component {
        Component::Camera(camera) => scene.set_camera_component(id, camera)?,
        Component::MeshRenderer(mesh) => scene.set_mesh_renderer(id, mesh)?,
        Component::LodGroup(group) => scene.set_lod_group(id, Some(group))?,
        component => scene.set_component(id, component)?,
    }
    Ok(json!({"id": id, "kind": kind_name}))
}

fn terrain_brush(arguments: &Value, state: &mut EditorState) -> Result<Value, String> {
    use crate::terrain_brush::{Brush, Tool};
    scene_mut(state)?.commit_terrain_stroke();
    let number = |name: &str, default: Option<f64>| -> Result<f64, String> {
        let value = match arguments.get(name) {
            Some(value) => value
                .as_f64()
                .ok_or_else(|| format!("{name} must be a finite number"))?,
            None => default.ok_or_else(|| format!("{name} is required"))?,
        };
        if !value.is_finite() {
            return Err(format!("{name} must be finite"));
        }
        Ok(value)
    };
    let byte = |name: &str| -> Result<u8, String> {
        arguments[name]
            .as_u64()
            .and_then(|v| u8::try_from(v).ok())
            .ok_or_else(|| format!("{name} must be an integer in 0..=255"))
    };
    // Validate supplied optional fields even when the selected tool does not use them.
    for name in ["layer_id", "foliage_type_id", "density"] {
        if arguments.get(name).is_some() {
            byte(name)?;
        }
    }
    if arguments.get("target_height").is_some() {
        number("target_height", None)?;
    }
    let tool = match required_string(arguments, "tool")? {
        "raise" => Tool::Raise,
        "lower" => Tool::Lower,
        "smooth" => Tool::Smooth,
        "flatten" => Tool::Flatten(number("target_height", None)?),
        "noise" => Tool::Noise,
        "paint_layer" => Tool::PaintLayer(byte("layer_id")?),
        "paint_foliage" => Tool::PaintFoliage(byte("foliage_type_id")?),
        "erase_foliage" => Tool::EraseFoliage,
        _ => return Err("unknown terrain brush tool".into()),
    };
    let brush = Brush {
        tool,
        radius: number("radius", None)?,
        strength: number("strength", None)?,
        hardness: number("hardness", Some(0.5))?,
        spacing: number("spacing", Some(0.25))?,
        noise_scale: number("noise_scale", Some(10.0))?,
        density: if arguments.get("density").is_some() || matches!(tool, Tool::PaintFoliage(_)) {
            byte("density")?
        } else {
            255
        },
    };
    let mut points: Vec<[f64; 2]> = serde_json::from_value(arguments["points"].clone())
        .map_err(|_| "points must contain world [x, z] number pairs".to_owned())?;
    let id = required_string(arguments, "object")?;
    let scene = scene_mut(state)?;
    scene.commit_terrain_stroke();
    let entry = scene
        .terrain_for_object(id)
        .ok_or("object has no loaded terrain")?;
    // Terrain components are static roots with translation only.
    let position = scene
        .object(id)
        .ok_or("object was not found")?
        .transform
        .position
        .to_meters();
    for point in &mut points {
        point[0] -= position[0];
        point[1] -= position[2];
    }
    let dabs = crate::terrain_brush::prepare_data_path(entry.data(), brush, &points)?;
    let slot = entry.slot();
    let changes = scene.apply_terrain_brush_path(slot, brush, dabs)?;
    Ok(json!({"changed_chunks":changes.coords().len(),"warnings":changes.warnings}))
}

fn remove_component(arguments: &Value, state: &mut EditorState) -> Result<Value, String> {
    let id = required_string(arguments, "id")?;
    let kind_name = required_string(arguments, "kind")?;
    let kind = parse_component_kind(kind_name)?;
    let scene = scene_mut(state)?;
    if Component::read(
        scene
            .object(id)
            .ok_or_else(|| format!("object {id:?} was not found"))?,
        kind,
    )
    .is_none()
    {
        return Err(format!("object {id:?} has no {kind_name} component"));
    }
    scene.end_continuous_edit();
    match kind {
        ComponentKind::Transform => return Err("transform cannot be removed".to_owned()),
        ComponentKind::Terrain => scene.edit_object(id, None, |object| {
            object.terrain = None;
            Ok(())
        })?,
        ComponentKind::Camera => scene.remove_camera(id)?,
        ComponentKind::MeshRenderer => scene.remove_mesh_renderer(id)?,
        ComponentKind::LodGroup => scene.set_lod_group(id, None)?,
        ComponentKind::Collider
        | ComponentKind::RigidBody
        | ComponentKind::CharacterController
        | ComponentKind::Joint => scene.remove_physics_component(id, kind)?,
        ComponentKind::AudioSource => scene.remove_audio_source(id)?,
        ComponentKind::AudioZone => scene.remove_audio_zone(id)?,
        ComponentKind::AcousticShape => scene.remove_acoustic_shape(id)?,
        ComponentKind::AcousticProbes => scene.remove_acoustic_probes(id)?,
        ComponentKind::Animator => scene.remove_animator(id)?,
        ComponentKind::SpotLight => scene.remove_spot_light(id)?,
        ComponentKind::ParticleEmitter => scene.remove_particle_emitter(id)?,
        ComponentKind::VolumetricFog => scene.remove_volumetric_fog(id)?,
        ComponentKind::Spline => scene.remove_spline(id)?,
        ComponentKind::SplineMesh => scene.remove_spline_mesh(id)?,
        ComponentKind::TrailRenderer => scene.remove_trail_renderer(id)?,
        ComponentKind::NetworkIdentity => scene.remove_network_identity(id)?,
        ComponentKind::NetworkTransform => scene.remove_network_transform(id)?,
        ComponentKind::UiCanvas => scene.edit_object(id, None, |o| {
            o.ui_canvas = None;
            Ok(())
        })?,
        _ => scene.edit_object(id, None, |object| {
            match kind {
                ComponentKind::PlayerController => object.player_controller = None,
                ComponentKind::NpcController => object.npc_controller = None,
                ComponentKind::Vision => object.vision = None,
                ComponentKind::Hearing => object.hearing = None,
                ComponentKind::DirectionalLight => object.directional_light = None,
                ComponentKind::Decal => object.decal = None,
                ComponentKind::ReflectionProbe => object.reflection_probe = None,
                ComponentKind::PointLight => object.point_light = None,
                ComponentKind::Projector => object.projector = None,
                ComponentKind::Environment => object.environment = None,
                _ => unreachable!(),
            }
            Ok(())
        })?,
    }
    Ok(json!({"id": id, "removed": kind_name}))
}

fn set_script_param(arguments: &Value, state: &mut EditorState) -> Result<Value, String> {
    let id = required_string(arguments, "id")?;
    let script_kind = required_string(arguments, "kind")?;
    let script_name = required_string(arguments, "script")?;
    let param = required_string(arguments, "param")?;
    if param.is_empty() {
        return Err("param must not be empty".to_owned());
    }
    let value: ParamValue = serde_json::from_value(
        arguments
            .get("value")
            .cloned()
            .ok_or_else(|| "value is required".to_owned())?,
    )
    .map_err(|error| format!("invalid script parameter: {error}"))?;
    let scene = scene_mut(state)?;
    scene.end_continuous_edit();
    scene.edit_object(id, None, |object| {
        let params = match script_kind {
            "lite" => object
                .lite_scripts
                .iter_mut()
                .find(|script| script.path.as_str() == script_name)
                .map(|script| &mut script.params),
            "heavy" => object
                .heavy_scripts
                .iter_mut()
                .find(|script| script.name == script_name)
                .map(|script| &mut script.params),
            other => return Err(format!("unknown script kind: {other}")),
        }
        .ok_or_else(|| format!("script {script_name:?} was not found on {id:?}"))?;
        params.insert(param.to_owned(), value);
        Ok(())
    })?;
    Ok(json!({"id": id, "script": script_name, "param": param}))
}

fn set_camera_active(arguments: &Value, state: &mut EditorState) -> Result<Value, String> {
    let id = required_string(arguments, "id")?;
    let active = arguments
        .get("active")
        .and_then(Value::as_bool)
        .ok_or_else(|| "active must be a boolean".to_owned())?;
    let scene = scene_mut(state)?;
    scene.end_continuous_edit();
    scene.set_camera_active(id, active)?;
    Ok(json!({"id": id, "active": active}))
}

fn set_static(arguments: &Value, state: &mut EditorState) -> Result<Value, String> {
    let id = required_string(arguments, "id")?;
    let is_static = arguments
        .get("static")
        .and_then(Value::as_bool)
        .ok_or_else(|| "static must be a boolean".to_owned())?;
    let children = match arguments.get("children") {
        None => false,
        Some(value) => value
            .as_bool()
            .ok_or_else(|| "children must be a boolean".to_owned())?,
    };
    let scene = scene_mut(state)?;
    scene.end_continuous_edit();
    scene.set_static(id, is_static, children)?;
    Ok(json!({"id": id, "static": is_static}))
}

fn history(state: &mut EditorState, redo: bool) -> Result<Value, String> {
    let scene = scene_mut(state)?;
    scene.end_continuous_edit();
    let changed = if redo { scene.redo() } else { scene.undo() };
    Ok(json!({"changed": changed}))
}

fn scene_mut(state: &mut EditorState) -> Result<&mut crate::scene_edit::EditorScene, String> {
    state
        .scene
        .as_mut()
        .ok_or_else(|| "no scene is open".to_owned())
}

fn require_project(state: &EditorState) -> Result<(), String> {
    if state.project.is_some() {
        Ok(())
    } else {
        Err("project is not open".to_owned())
    }
}

fn optional_position(arguments: &Value, key: &str) -> Result<Option<[f32; 3]>, String> {
    arguments
        .get(key)
        .map(|value| {
            serde_json::from_value::<[f32; 3]>(value.clone())
                .map_err(|error| format!("{key}: {error}"))
        })
        .transpose()
}

fn nullable_string(arguments: &Value, key: &str) -> Result<Option<String>, String> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(format!("{key} must be a string or null")),
    }
}

fn string_array(arguments: &Value, key: &str) -> Result<Vec<String>, String> {
    optional_string_array(arguments, key)?.ok_or_else(|| format!("{key} is required"))
}

fn optional_string_array(arguments: &Value, key: &str) -> Result<Option<Vec<String>>, String> {
    arguments
        .get(key)
        .map(|value| {
            value
                .as_array()
                .ok_or_else(|| format!("{key} must be an array"))?
                .iter()
                .map(|item| {
                    item.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| format!("each {key} item must be a string"))
                })
                .collect()
        })
        .transpose()
}

fn parse_value<T: DeserializeOwned>(value: Option<&Value>, name: &str) -> Result<T, String> {
    serde_json::from_value(
        value
            .cloned()
            .ok_or_else(|| format!("{name} is required"))?,
    )
    .map_err(|error| format!("invalid {name}: {error}"))
}

fn component_from_value(kind: ComponentKind, value: Value) -> Result<Component, String> {
    macro_rules! parse {
        ($type:ty, $variant:ident) => {
            serde_json::from_value::<$type>(value)
                .map(Component::$variant)
                .map_err(|error| format!("invalid {} component: {error}", stringify!($variant)))
        };
    }
    match kind {
        ComponentKind::Transform => parse!(SceneTransform, Transform),
        ComponentKind::Terrain => parse!(engine_scene::TerrainComponent, Terrain),
        ComponentKind::Camera => parse!(CameraComponent, Camera),
        ComponentKind::MeshRenderer => parse!(MeshRenderer, MeshRenderer),
        ComponentKind::LodGroup => parse!(LodGroup, LodGroup),
        ComponentKind::DirectionalLight => parse!(DirectionalLightComponent, DirectionalLight),
        ComponentKind::Decal => parse!(engine_scene::DecalComponent, Decal),
        ComponentKind::ReflectionProbe => {
            parse!(engine_scene::ReflectionProbeComponent, ReflectionProbe)
        }
        ComponentKind::PointLight => parse!(PointLightComponent, PointLight),
        ComponentKind::SpotLight => parse!(SpotLightComponent, SpotLight),
        ComponentKind::Projector => parse!(engine_scene::ProjectorComponent, Projector),
        ComponentKind::Environment => parse!(EnvironmentComponent, Environment),
        ComponentKind::Collider => parse!(ColliderComponent, Collider),
        ComponentKind::RigidBody => parse!(RigidBodyComponent, RigidBody),
        ComponentKind::CharacterController => {
            parse!(CharacterControllerComponent, CharacterController)
        }
        ComponentKind::PlayerController => parse!(
            Box<engine_scene::PlayerControllerComponent>,
            PlayerController
        ),
        ComponentKind::NpcController => {
            parse!(Box<engine_scene::NpcControllerComponent>, NpcController)
        }
        ComponentKind::Vision => parse!(engine_scene::VisionComponent, Vision),
        ComponentKind::Hearing => parse!(engine_scene::HearingComponent, Hearing),
        ComponentKind::Joint => parse!(JointComponent, Joint),
        ComponentKind::AudioSource => parse!(AudioSourceComponent, AudioSource),
        ComponentKind::AudioZone => parse!(AudioZoneComponent, AudioZone),
        ComponentKind::AcousticShape => parse!(AcousticShapeComponent, AcousticShape),
        ComponentKind::AcousticProbes => parse!(AcousticProbesComponent, AcousticProbes),
        ComponentKind::Animator => parse!(AnimatorComponent, Animator),
        ComponentKind::ParticleEmitter => parse!(ParticleEmitterComponent, ParticleEmitter),
        ComponentKind::VolumetricFog => {
            parse!(engine_scene::VolumetricFogComponent, VolumetricFog)
        }
        ComponentKind::NetworkIdentity => parse!(NetworkIdentityComponent, NetworkIdentity),
        ComponentKind::NetworkTransform => parse!(NetworkTransformComponent, NetworkTransform),
        ComponentKind::UiCanvas => parse!(engine_scene::UiCanvasComponent, UiCanvas),
        ComponentKind::Spline => parse!(engine_scene::SplineComponent, Spline),
        ComponentKind::SplineMesh => parse!(engine_scene::SplineMeshComponent, SplineMesh),
        ComponentKind::TrailRenderer => {
            parse!(engine_scene::TrailRendererComponent, TrailRenderer)
        }
    }
}

fn merge_json(base: &mut Value, patch: Value) {
    match (base, patch) {
        (Value::Object(base), Value::Object(patch)) => {
            for (key, value) in patch {
                if let Some(existing) = base.get_mut(&key) {
                    merge_json(existing, value);
                } else {
                    base.insert(key, value);
                }
            }
        }
        (base, patch) => *base = patch,
    }
}

fn merge_component_json(kind: ComponentKind, base: &mut Value, patch: Value) {
    let shape_kind_changed = kind == ComponentKind::AudioZone
        && audio_zone_shape_kind(base)
            .zip(audio_zone_shape_kind(&patch))
            .is_some_and(|(current, next)| current != next);
    if shape_kind_changed {
        let mut remaining = patch;
        if let (Some(base), Some(patch)) = (base.as_object_mut(), remaining.as_object_mut())
            && let Some(shape) = patch.remove("shape")
        {
            base.insert("shape".to_owned(), shape);
        }
        merge_json(base, remaining);
    } else {
        // Позиция задана ровно одним полем: новое вытесняет прежнее другого вида.
        if kind == ComponentKind::Transform
            && let Some(base) = base.as_object_mut()
        {
            if patch.get("position").is_some() {
                base.remove("position_parts");
            }
            if patch.get("position_parts").is_some() {
                base.remove("position");
            }
        }
        merge_json(base, patch);
    }
}

fn audio_zone_shape_kind(value: &Value) -> Option<&str> {
    value.get("shape")?.get("kind")?.as_str()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::new_project::create_project;
    use crate::project::OpenProject;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn brush_fixture() -> (TempProject, String) {
        let mut fixture = TempProject::new();
        let terrain =
            crate::terrain_brush::tests::fixture(&[engine_terrain::ChunkCoord::new(0, 0)]);
        let id = fixture
            .state
            .scene
            .as_mut()
            .unwrap()
            .create_terrain_from_asset(
                VirtualPath::parse("memory.rveterrain").unwrap(),
                terrain,
                [0.0; 3],
                "Ground",
            )
            .unwrap();
        (fixture, id)
    }

    fn brush_args(id: &str) -> Value {
        json!({"object":id,"tool":"raise","points":[[10,10],[12,10]],"radius":4,"strength":1,"hardness":1})
    }

    fn terrain_bytes(state: &EditorState, id: &str) -> Vec<Vec<u8>> {
        state
            .scene
            .as_ref()
            .unwrap()
            .terrain_for_object(id)
            .unwrap()
            .terrain()
            .chunks()
            .map(|(_, c)| c.encode().unwrap())
            .collect()
    }

    #[test]
    fn terrain_brush_pins_only_the_local_window_above_legacy_capacity() {
        let mut fixture = TempProject::new();
        let mut desc = engine_terrain::TerrainDesc::new(vec![engine_terrain::TerrainLayer::new(
            0, "Default", "a.png",
        )]);
        desc.chunks = (0..1009)
            .map(|x| engine_terrain::ChunkCoord::new(x, 0))
            .collect();
        let root = fixture
            .state
            .project
            .as_ref()
            .unwrap()
            .assets_dir
            .root()
            .to_owned();
        let path = VirtualPath::parse("large.rveterrain").unwrap();
        std::fs::write(root.join("large.rveterrain"), desc.to_toml().unwrap()).unwrap();
        std::fs::create_dir_all(root.join("large.chunks")).unwrap();
        for &c in &desc.chunks[..2] {
            let p = engine_terrain::TerrainDesc::chunk_path(&path, c).unwrap();
            let bytes = engine_terrain::TerrainChunk::new(c, 0)
                .unwrap()
                .encode()
                .unwrap();
            std::fs::write(root.join(p.as_str().trim_start_matches('/')), bytes).unwrap();
        }
        let scene = fixture.state.scene.as_mut().unwrap();
        let slot = scene.load_terrain_path(&root, path.as_str()).unwrap();
        let data = scene.terrains().by_slot(slot).unwrap().data().clone();
        let id = scene
            .create_terrain_from_asset(path, data, [0.; 3], "Ground")
            .unwrap();
        let result = call("terrain_brush", &brush_args(&id), &mut fixture.state).unwrap();
        assert_eq!(result["changed_chunks"], 1);
        let scene = fixture.state.scene.as_ref().unwrap();
        assert!(!scene.terrain_stroke_active());
        assert_eq!(
            scene
                .terrains()
                .by_slot(slot)
                .unwrap()
                .pages()
                .unwrap()
                .metrics()
                .0,
            2
        );
    }

    #[test]
    fn character_settings_and_independent_sensors_round_trip_through_mcp() {
        use crate::scene_edit::{CharacterRole, NewObject};
        let mut fixture = TempProject::new();
        let state = &mut fixture.state;
        let get = |state: &mut EditorState, id: &str, kind: &str| {
            crate::mcp::read::call(
                "get_component",
                &json!({"id":id,"kind":kind}),
                state,
                engine_mcp::Permissions::default(),
            )
            .unwrap()["value"]
                .clone()
        };
        for (role, kind) in [
            (CharacterRole::Player, "player_controller"),
            (CharacterRole::Npc, "npc_controller"),
        ] {
            state.create_object(&NewObject::Character(role), None);
            let id = state
                .scene
                .as_ref()
                .unwrap()
                .selection()
                .unwrap()
                .to_owned();
            let before = get(state, &id, kind);
            call(
                "set_component",
                &json!({"id":id,"kind":kind,"value":{"locomotion":{"run_speed":7.0}}}),
                state,
            )
            .unwrap();
            let after = get(state, &id, kind);
            assert_eq!(after["profile"], before["profile"]);
            assert_eq!(after["locomotion"]["run_speed"], 7.0);
            call("undo", &json!({}), state).unwrap();
            assert_eq!(get(state, &id, kind), before);
        }
        for kind in ["vision", "hearing"] {
            let args = json!({"id":"camera","kind":kind});
            call(
                "set_component",
                &json!({"id":"camera","kind":kind,"value":{"range":8.0}}),
                state,
            )
            .unwrap();
            assert!(
                call(
                    "set_component",
                    &json!({"id":"camera","kind":kind,"value":{"interval":0.0}}),
                    state
                )
                .is_err()
            );
            assert_eq!(get(state, "camera", kind)["range"], 8.0);
            call("remove_component", &args, state).unwrap();
            call("undo", &json!({}), state).unwrap();
            assert_eq!(get(state, "camera", kind)["range"], 8.0);
        }
    }

    #[test]
    fn spline_is_added_merged_validated_and_removed() {
        let mut fixture = TempProject::new();
        let created = call(
            "create_object",
            &json!({"kind": "empty"}),
            &mut fixture.state,
        )
        .unwrap();
        let id = created["id"].as_str().unwrap().to_owned();
        let spline = |fixture: &TempProject| {
            let scene = fixture.state.scene.as_ref().unwrap();
            scene.object(&id).unwrap().spline.clone()
        };
        let set = |merge: bool, value: Value, fixture: &mut TempProject| {
            call(
                "set_component",
                &json!({"id": id, "kind": "spline", "merge": merge, "value": value}),
                &mut fixture.state,
            )
        };
        set(
            false,
            json!({"kind": "linear", "points": [{"position": [0.0, 0.0, 0.0]},
                {"position": [3.0, 0.0, 0.0]}]}),
            &mut fixture,
        )
        .unwrap();
        set(true, json!({"closed": true}), &mut fixture).unwrap();
        let edited = engine_scene::SplineComponent {
            kind: engine_scene::SplineKind::Linear,
            closed: true,
            points: [[0.0; 3], [3.0, 0.0, 0.0]]
                .map(engine_scene::SplinePoint::new)
                .to_vec(),
        };
        assert_eq!(spline(&fixture), Some(edited.clone()));
        let too_long = vec![json!({"position": [0.0, 0.0, 0.0]}); 1025];
        set(true, json!({"points": too_long}), &mut fixture).unwrap_err();
        set(true, json!({"kind": "cubic"}), &mut fixture).unwrap_err();
        assert_eq!(spline(&fixture), Some(edited));
        call(
            "remove_component",
            &json!({"id": id, "kind": "spline"}),
            &mut fixture.state,
        )
        .unwrap();
        assert_eq!(spline(&fixture), None);
    }

    #[test]
    fn projector_adds_its_spot_light_and_is_removed_with_it() {
        let mut fixture = TempProject::new();
        let created = call(
            "create_object",
            &json!({"kind": "empty"}),
            &mut fixture.state,
        )
        .unwrap();
        let id = created["id"].as_str().unwrap().to_owned();
        let object = |fixture: &TempProject| {
            let scene = fixture.state.scene.as_ref().unwrap();
            scene.object(&id).unwrap().clone()
        };
        let set = |kind: &str, merge: bool, value: Value, fixture: &mut TempProject| {
            call(
                "set_component",
                &json!({"id": id, "kind": kind, "merge": merge, "value": value}),
                &mut fixture.state,
            )
        };
        let remove = |kind: &str, fixture: &mut TempProject| {
            call(
                "remove_component",
                &json!({"id": id, "kind": kind}),
                &mut fixture.state,
            )
        };
        set("projector", false, json!({}), &mut fixture).unwrap();
        assert!(object(&fixture).projector.is_some());
        assert!(object(&fixture).spot_light.unwrap().shadows);
        assert!(fixture.state.scene.as_mut().unwrap().undo());
        assert!(object(&fixture).projector.is_none() && object(&fixture).spot_light.is_none());
        let light = json!({"intensity": 7.0});
        set("spot_light", false, light, &mut fixture).unwrap();
        set(
            "projector",
            false,
            json!({"image": "/img/slide.png"}),
            &mut fixture,
        )
        .unwrap();
        set("projector", true, json!({"shape": "rect"}), &mut fixture).unwrap();
        let expected = engine_scene::ProjectorComponent {
            shape: engine_scene::ProjectorShape::Rect,
            image: Some(engine_files::VirtualPath::parse("/img/slide.png").unwrap()),
            ..Default::default()
        };
        assert_eq!(object(&fixture).projector, Some(expected.clone()));
        assert_eq!(object(&fixture).spot_light.unwrap().intensity, 7.0);
        let scene = fixture.state.scene.as_ref().unwrap();
        let assets = &scene.document().assets;
        assert!(
            assets
                .iter()
                .any(|a| Some(&a.path) == expected.image.as_ref())
        );
        set("projector", true, json!({"image": null}), &mut fixture).unwrap();
        assert!(object(&fixture).projector.unwrap().image.is_none());
        assert!(fixture.state.scene.as_mut().unwrap().undo());
        set("projector", true, json!({"image": "/a.jpg"}), &mut fixture).unwrap_err();
        let clip = json!({"video": "/img/clip.mp4", "loop": false});
        set("projector", true, clip, &mut fixture).unwrap_err();
        let clip = json!({"image": null, "video": "/img/clip.mp4", "loop": false});
        set("projector", true, clip, &mut fixture).unwrap();
        let read = json!({"id": id, "kind": "projector"});
        let read = super::super::read::call(
            "get_component",
            &read,
            &mut fixture.state,
            engine_mcp::Permissions::default(),
        )
        .unwrap();
        assert_eq!(read["value"]["video"], "/img/clip.mp4", "{read}");
        assert_eq!(read["value"]["loop"], false, "{read}");
        set("projector", true, json!({"playing": false}), &mut fixture).unwrap();
        let projector = object(&fixture).projector.unwrap();
        assert!(projector.image.is_none() && !projector.looped && !projector.playing);
        let scene = fixture.state.scene.as_ref().unwrap();
        let mut assets = scene.document().assets.iter();
        assert!(assets.any(|a| Some(&a.path) == projector.video.as_ref()));
        for _ in 0..2 {
            assert!(fixture.state.scene.as_mut().unwrap().undo());
        }
        let reset = Component::reset(&object(&fixture), ComponentKind::Projector);
        assert!(matches!(
            reset,
            Some(Component::Projector(value))
                if value.image == expected.image && value.shape == Default::default()
        ));

        remove("projector", &mut fixture).unwrap();
        assert!(object(&fixture).projector.is_none() && object(&fixture).spot_light.is_some());
        let scene = fixture.state.scene.as_mut().unwrap();
        assert!(scene.undo());
        remove("spot_light", &mut fixture).unwrap();
        assert!(object(&fixture).projector.is_none() && object(&fixture).spot_light.is_none());
        assert!(fixture.state.scene.as_mut().unwrap().undo());
        assert_eq!(object(&fixture).projector, Some(expected));

        let created = json!({"kind": "projector"});
        let created = call("create_object", &created, &mut fixture.state).unwrap();
        let scene = fixture.state.scene.as_ref().unwrap();
        let created = scene.object(created["id"].as_str().unwrap()).unwrap();
        assert!(created.projector.is_some() && created.spot_light.unwrap().shadows);
    }

    #[test]
    fn ribbons_are_merged_validated_and_removed() {
        let mut fixture = TempProject::new();
        let created = call(
            "create_object",
            &json!({"kind": "empty"}),
            &mut fixture.state,
        )
        .unwrap();
        let id = created["id"].as_str().unwrap().to_owned();
        let object = |fixture: &TempProject| {
            let scene = fixture.state.scene.as_ref().unwrap();
            scene.object(&id).unwrap().clone()
        };
        let set = |kind: &str, merge: bool, value: Value, fixture: &mut TempProject| {
            call(
                "set_component",
                &json!({"id": id, "kind": kind, "merge": merge, "value": value}),
                &mut fixture.state,
            )
        };
        set("spline_mesh", false, json!({"width": 2.0}), &mut fixture).unwrap();
        set(
            "spline_mesh",
            true,
            json!({"tile_length": 0.0}),
            &mut fixture,
        )
        .unwrap();
        let mesh = object(&fixture).spline_mesh.unwrap();
        assert_eq!((mesh.width, mesh.tile_length), (2.0, 0.0));
        assert!(object(&fixture).spline.is_some());
        set("spline_mesh", true, json!({"width": 0.0}), &mut fixture).unwrap_err();

        set(
            "trail_renderer",
            false,
            json!({"source": "blade", "blade_end": [0.0, 1.2, 0.0]}),
            &mut fixture,
        )
        .unwrap();
        set(
            "trail_renderer",
            true,
            json!({"lifetime": 0.3, "fade_time": 0.2}),
            &mut fixture,
        )
        .unwrap();
        let expected = engine_scene::TrailRendererComponent {
            source: engine_scene::TrailSource::Blade,
            blade_end: [0.0, 1.2, 0.0],
            lifetime: 0.3,
            fade_time: 0.2,
            ..Default::default()
        };
        assert_eq!(object(&fixture).trail_renderer, Some(expected.clone()));
        set(
            "trail_renderer",
            true,
            json!({"max_points": 1}),
            &mut fixture,
        )
        .unwrap_err();
        set("trail_renderer", true, json!({"points": []}), &mut fixture).unwrap_err();
        assert_eq!(object(&fixture).trail_renderer, Some(expected));

        for kind in ["trail_renderer", "spline_mesh"] {
            call(
                "remove_component",
                &json!({"id": id, "kind": kind}),
                &mut fixture.state,
            )
            .unwrap();
        }
        let object = object(&fixture);
        assert!(object.trail_renderer.is_none() && object.spline_mesh.is_none());
        assert!(object.spline.is_some());
    }

    #[test]
    fn volumetric_fog_is_created_merged_validated_and_removed() {
        let mut fixture = TempProject::new();
        let created = call(
            "create_object",
            &json!({"kind": "volumetric_fog"}),
            &mut fixture.state,
        )
        .unwrap();
        let id = created["id"].as_str().unwrap().to_owned();
        let fog = |fixture: &TempProject| {
            let scene = fixture.state.scene.as_ref().unwrap();
            scene.object(&id).unwrap().volumetric_fog
        };
        let initial = fog(&fixture).unwrap();
        call(
            "set_component",
            &json!({"id": id, "kind": "volumetric_fog", "merge": true,
                "value": {"density": 0.4, "quality": "low"}}),
            &mut fixture.state,
        )
        .unwrap();
        let edited = engine_scene::VolumetricFogComponent {
            density: 0.4,
            quality: engine_scene::FogQualityMode::Low,
            ..initial
        };
        assert_eq!(fog(&fixture), Some(edited));
        call(
            "set_component",
            &json!({"id": id, "kind": "volumetric_fog", "merge": true, "value": {"opacity": 2.0}}),
            &mut fixture.state,
        )
        .unwrap_err();
        assert_eq!(fog(&fixture), Some(edited));
        call(
            "remove_component",
            &json!({"id": id, "kind": "volumetric_fog"}),
            &mut fixture.state,
        )
        .unwrap();
        assert_eq!(fog(&fixture), None);
    }

    #[test]
    fn noise_scale_defaults_to_ten_metres() {
        let (mut default, default_id) = brush_fixture();
        let (mut explicit, explicit_id) = brush_fixture();
        let mut args = brush_args(&default_id);
        args["tool"] = json!("noise");
        call("terrain_brush", &args, &mut default.state).unwrap();
        args["object"] = json!(explicit_id);
        args["noise_scale"] = json!(10.0);
        call("terrain_brush", &args, &mut explicit.state).unwrap();
        assert_eq!(
            terrain_bytes(&default.state, &default_id),
            terrain_bytes(&explicit.state, &explicit_id)
        );
    }

    #[test]
    fn terrain_brush_matches_core_and_is_one_undo_entry() {
        use crate::terrain_brush::{Tool, *};
        let (mut fixture, id) = brush_fixture();
        let before = terrain_bytes(&fixture.state, &id);
        let mut expected = fixture
            .state
            .scene
            .as_ref()
            .unwrap()
            .terrain_for_object(&id)
            .unwrap()
            .terrain()
            .clone();
        let brush = crate::terrain_brush::tests::brush(Tool::Raise);
        for point in
            crate::terrain_brush::prepare_path(&expected, brush, &[[10.0, 10.0], [12.0, 10.0]])
                .unwrap()
        {
            dab(&mut expected, brush, point).unwrap();
        }
        let result = call("terrain_brush", &brush_args(&id), &mut fixture.state).unwrap();
        assert_eq!(result["changed_chunks"], 1);
        let after = terrain_bytes(&fixture.state, &id);
        assert_eq!(
            after,
            expected
                .chunks()
                .map(|(_, c)| c.encode().unwrap())
                .collect::<Vec<_>>()
        );
        assert_ne!(before, after);
        call("undo", &json!({}), &mut fixture.state).unwrap();
        assert_eq!(terrain_bytes(&fixture.state, &id), before);
        call("redo", &json!({}), &mut fixture.state).unwrap();
        assert_eq!(terrain_bytes(&fixture.state, &id), after);
        call("undo", &json!({}), &mut fixture.state).unwrap();
        assert!(fixture.state.scene.as_mut().unwrap().undo());
        assert!(
            fixture
                .state
                .scene
                .as_ref()
                .unwrap()
                .terrain_for_object(&id)
                .is_none()
        );
    }

    #[test]
    fn transform_writes_keep_precise_axes_unless_they_change() {
        let mut fixture = TempProject::new();
        let created = call(
            "create_object",
            &json!({"kind": "empty"}),
            &mut fixture.state,
        )
        .unwrap();
        let id = created["id"].as_str().unwrap().to_owned();
        let read = |fixture: &TempProject| {
            let scene = fixture.state.scene.as_ref().unwrap();
            serde_json::to_value(scene.object(&id).unwrap().transform).unwrap()
        };
        let parts = json!({"sector":[9766,1,0],"offset":[-383.99,-423.9,2.0]});
        let write = |fixture: &mut TempProject, tool: &str, value: Value| {
            let arguments = if tool == "set_transform" {
                json!({"id":id,"transform":value})
            } else {
                json!({"id":id,"kind":"transform","value":value})
            };
            call(tool, &arguments, &mut fixture.state)
        };
        let precise = |fixture: &TempProject| {
            let transform = read(fixture);
            assert!(transform.get("position").is_none(), "{transform}");
            transform["position_parts"].clone()
        };

        write(
            &mut fixture,
            "set_component",
            json!({"position_parts":parts}),
        )
        .unwrap();
        let written = precise(&fixture);
        assert_eq!(written["sector"], json!([9766, 1, 0]));

        // Поворот без позиции и полная запись прочитанных f32 сохраняют части.
        write(
            &mut fixture,
            "set_component",
            json!({"rotation":[0.0,90.0,0.0]}),
        )
        .unwrap();
        assert_eq!(precise(&fixture), written);
        let shown = [10_000_000.0_f32, 600.1, 2.0];
        for tool in ["set_transform", "set_component"] {
            write(
                &mut fixture,
                tool,
                json!({"position":shown,"rotation":[0.0,45.0,0.0],"scale":[2.0,2.0,2.0]}),
            )
            .unwrap();
            assert_eq!(precise(&fixture), written, "{tool}");
        }

        // Изменена только Z: X и Y остаются точными.
        write(
            &mut fixture,
            "set_component",
            json!({"position":[shown[0],shown[1],3.0]}),
        )
        .unwrap();
        let moved = precise(&fixture);
        assert_eq!(moved["sector"], json!([9766, 1, 0]));
        assert_eq!(moved["offset"][0], written["offset"][0]);
        assert_eq!(moved["offset"][1], written["offset"][1]);
        assert_eq!(moved["offset"][2], json!(3.0));

        let before = read(&fixture);
        let error = write(
            &mut fixture,
            "set_component",
            json!({"position":[0.0,0.0,0.0],"position_parts":parts}),
        )
        .unwrap_err();
        assert!(error.contains("position_parts"), "{error}");
        assert_eq!(read(&fixture), before);
        for field in ["position", "position_parts", "rotation", "scale"] {
            for tool in ["set_transform", "set_component"] {
                assert!(
                    write(&mut fixture, tool, json!({field: null})).is_err(),
                    "{tool} {field}"
                );
                assert_eq!(read(&fixture), before, "{tool} {field}");
            }
        }

        // Все оси новые: позиция снова помещается в f32.
        write(
            &mut fixture,
            "set_transform",
            json!({"position":[1.0,2.0,3.0]}),
        )
        .unwrap();
        assert_eq!(read(&fixture)["position"], json!([1.0, 2.0, 3.0]));
        assert!(read(&fixture).get("position_parts").is_none());
    }

    #[test]
    fn terrain_brush_world_points_follow_object_translation() {
        let (mut local, local_id) = brush_fixture();
        let (mut shifted, shifted_id) = brush_fixture();
        call(
            "set_component",
            &json!({"id":shifted_id,"kind":"transform",
            "value":{"position":[100.0,7.0,-50.0]}}),
            &mut shifted.state,
        )
        .unwrap();
        call("terrain_brush", &brush_args(&local_id), &mut local.state).unwrap();
        let mut args = brush_args(&shifted_id);
        args["points"] = json!([[110, -40], [112, -40]]);
        call("terrain_brush", &args, &mut shifted.state).unwrap();
        assert_eq!(
            terrain_bytes(&local.state, &local_id),
            terrain_bytes(&shifted.state, &shifted_id)
        );
    }

    #[test]
    fn terrain_brush_chunk_budget_is_atomic_and_commits_ui_stroke() {
        use engine_terrain::ChunkCoord;
        let (mut fixture, id) = brush_fixture();
        let scene = fixture.state.scene.as_mut().unwrap();
        let slot = scene.terrain_for_object(&id).unwrap().slot();
        scene.begin_terrain_stroke(slot).unwrap();
        scene
            .update_terrain_stroke(
                crate::terrain_brush::tests::brush(crate::terrain_brush::Tool::Raise),
                [20.0, 20.0],
            )
            .unwrap();
        call("terrain_brush", &brush_args(&id), &mut fixture.state).unwrap();
        assert!(
            !fixture
                .state
                .scene
                .as_ref()
                .unwrap()
                .terrain_stroke_active()
        );
        call("undo", &json!({}), &mut fixture.state).unwrap();
        let terrain = fixture
            .state
            .scene
            .as_ref()
            .unwrap()
            .terrain_for_object(&id)
            .unwrap()
            .terrain();
        assert!(terrain.height_at(20.0, 20.0).unwrap() > 0.0);
        assert_eq!(terrain.height_at(10.0, 10.0).unwrap(), 0.0);

        let terrain = crate::terrain_brush::tests::fixture(
            &(0..65).map(|x| ChunkCoord::new(x, 0)).collect::<Vec<_>>(),
        );
        let large = fixture
            .state
            .scene
            .as_mut()
            .unwrap()
            .create_terrain_from_asset(
                VirtualPath::parse("large.rveterrain").unwrap(),
                terrain,
                [0.0; 3],
                "Large",
            )
            .unwrap();
        let before = terrain_bytes(&fixture.state, &large);
        let mut args = brush_args(&large);
        args["radius"] = json!(128);
        args["spacing"] = json!(2);
        args["points"] = json!([[128, 128], [16512, 128]]);
        assert!(
            call("terrain_brush", &args, &mut fixture.state)
                .unwrap_err()
                .contains("64 chunks")
        );
        assert_eq!(terrain_bytes(&fixture.state, &large), before);
    }

    #[test]
    fn terrain_brush_rejects_invalid_requests_without_mutation() {
        let (mut fixture, id) = brush_fixture();
        let before = terrain_bytes(&fixture.state, &id);
        for (key, value) in [
            ("object", json!("missing")),
            ("object", json!("camera")),
            ("tool", json!("bad")),
            ("tool", json!("flatten")),
            ("tool", json!("paint_layer")),
            ("tool", json!("paint_foliage")),
            ("radius", json!(0)),
            ("radius", json!(129)),
            ("strength", json!(-1)),
            ("strength", json!(2)),
            ("hardness", json!(2)),
            ("spacing", json!(0)),
            ("spacing", json!(3)),
            ("noise_scale", json!(0)),
            ("density", json!(0)),
            ("density", json!(256)),
            ("layer_id", json!(-1)),
            ("foliage_type_id", json!(256)),
            ("target_height", json!(null)),
            ("radius", json!(null)),
            ("points", json!([])),
            ("points", json!([[0]])),
            ("points", json!([[0, 0], [100000, 0]])),
            ("points", json!(vec![[0, 0]; 1025])),
            ("points", json!([[10, 10], [3010, 10], [10, 10]])),
            ("points", json!([[null, 0]])),
        ] {
            let mut args = brush_args(&id);
            args[key] = value;
            assert!(
                call("terrain_brush", &args, &mut fixture.state).is_err(),
                "{args}"
            );
            assert_eq!(terrain_bytes(&fixture.state, &id), before);
        }
        for (tool, extra) in [
            ("paint_layer", json!({"layer_id":250})),
            (
                "paint_foliage",
                json!({"foliage_type_id":250,"density":200}),
            ),
        ] {
            let mut args = brush_args(&id);
            args["tool"] = json!(tool);
            args.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            assert!(call("terrain_brush", &args, &mut fixture.state).is_err());
            assert_eq!(terrain_bytes(&fixture.state, &id), before);
        }
        let mut args = brush_args(&id);
        args["points"] = json!([[-100, -100]]);
        assert_eq!(
            call("terrain_brush", &args, &mut fixture.state).unwrap()["changed_chunks"],
            0
        );
        assert_eq!(terrain_bytes(&fixture.state, &id), before);
    }

    #[test]
    fn ui_canvas_component_round_trips_through_mcp_and_rejects_invalid_paths() {
        let kind = parse_component_kind("ui_canvas").unwrap();
        let component = component_from_value(
            kind,
            json!({"document":"/ui/hud.rveui","visible":false,"layer":7}),
        )
        .unwrap();
        let value = component_value(component).unwrap();
        assert_eq!(value["layer"], 7);
        assert_eq!(value["visible"], false);
        assert!(component_from_value(kind, json!({"document":"../outside.rveui"})).is_err());
    }

    #[test]
    fn terrain_component_can_be_read_set_removed_and_undone_through_mcp() {
        let mut fixture = TempProject::new();
        std::fs::write(
            fixture.root.join("Fixture/Assets/terrain.rveterrain"),
            "version = 2\ncell_size = 1.0\nheight_step = 0.015625\n\n[[layers]]\nid = 0\nname = \"Grass\"\nalbedo = \"/textures/grass.png\"\n",
        )
        .unwrap();

        call(
            "set_static",
            &json!({"id":"camera","static":true}),
            &mut fixture.state,
        )
        .unwrap();
        call(
            "set_component",
            &json!({"id":"camera","kind":"terrain","value":{"terrain":"/terrain.rveterrain", "collides":false, "physics_material":"/ground.rvephysmat", "stream_distance":640.0}}),
            &mut fixture.state,
        )
        .unwrap();
        let scene = fixture.state.scene.as_ref().unwrap();
        let terrain = scene.object("camera").unwrap().terrain.as_ref().unwrap();
        assert_eq!(terrain.terrain.as_str(), "terrain.rveterrain");
        assert!(!terrain.collides);
        assert_eq!(
            terrain.physics_material.as_ref().unwrap().as_str(),
            "ground.rvephysmat"
        );
        let value = component_value(
            Component::read(scene.object("camera").unwrap(), ComponentKind::Terrain).unwrap(),
        )
        .unwrap();
        assert_eq!(value["collides"], false);
        assert_eq!(value["physics_material"], "/ground.rvephysmat");
        assert_eq!(value["stream_distance"], 640.0);
        assert_eq!(
            component_value(
                Component::read(scene.object("camera").unwrap(), ComponentKind::Terrain).unwrap()
            )
            .unwrap()["terrain"],
            "/terrain.rveterrain"
        );
        assert!(scene.terrains().by_path("terrain.rveterrain").is_some());

        call(
            "remove_component",
            &json!({"id":"camera","kind":"terrain"}),
            &mut fixture.state,
        )
        .unwrap();
        assert!(
            fixture
                .state
                .scene
                .as_ref()
                .unwrap()
                .object("camera")
                .unwrap()
                .terrain
                .is_none()
        );
        call("undo", &json!({}), &mut fixture.state).unwrap();
        assert!(
            fixture
                .state
                .scene
                .as_ref()
                .unwrap()
                .object("camera")
                .unwrap()
                .terrain
                .is_some()
        );
    }

    #[test]
    fn audio_zone_can_be_added_removed_and_undone_through_mcp() {
        let mut fixture = TempProject::new();
        let zone = json!({
            "shape": {"kind":"sphere", "radius":2.0},
            "margin":1.5,
            "loop":"/audio/wind.ogg",
            "rules":[{"event":"/audio/birds.rvesound", "per_minute":8.0, "burst":2, "height":1.0}]
        });
        call(
            "set_component",
            &json!({"id":"camera", "kind":"audio_zone", "value":zone}),
            &mut fixture.state,
        )
        .unwrap();
        assert_eq!(
            fixture
                .state
                .scene
                .as_ref()
                .unwrap()
                .object("camera")
                .unwrap()
                .audio_zone
                .as_ref()
                .unwrap()
                .margin,
            1.5
        );
        call(
            "remove_component",
            &json!({"id":"camera", "kind":"audio_zone"}),
            &mut fixture.state,
        )
        .unwrap();
        assert!(
            fixture
                .state
                .scene
                .as_ref()
                .unwrap()
                .object("camera")
                .unwrap()
                .audio_zone
                .is_none()
        );
        call("undo", &json!({}), &mut fixture.state).unwrap();
        assert!(
            fixture
                .state
                .scene
                .as_ref()
                .unwrap()
                .object("camera")
                .unwrap()
                .audio_zone
                .is_some()
        );
    }

    #[test]
    fn joint_can_be_added_merged_removed_and_undone_through_mcp() {
        let mut fixture = TempProject::new();
        for (kind, value) in [
            ("collider", json!({})),
            ("rigid_body", json!({"kind":"dynamic"})),
            ("joint", json!({"kind":"hinge","limits_deg":[-30.0,30.0]})),
        ] {
            call(
                "set_component",
                &json!({"id":"camera","kind":kind,"merge":false,"value":value}),
                &mut fixture.state,
            )
            .unwrap();
        }
        call(
            "set_component",
            &json!({"id":"camera","kind":"joint","value":{"break_force":200.0}}),
            &mut fixture.state,
        )
        .unwrap();
        let joint = |fixture: &TempProject| {
            let scene = fixture.state.scene.as_ref().unwrap();
            scene.object("camera").unwrap().joint.clone()
        };
        let merged = joint(&fixture).unwrap();
        assert_eq!(merged.kind, engine_scene::JointType::Hinge);
        assert_eq!(merged.limits_deg, Some([-30.0, 30.0]));
        assert_eq!(merged.break_force, Some(200.0));

        let error = call(
            "set_component",
            &json!({"id":"camera","kind":"joint","value":{"connected":"missing"}}),
            &mut fixture.state,
        )
        .unwrap_err();
        assert!(error.contains("missing"), "{error}");
        assert_eq!(joint(&fixture), Some(merged.clone()));

        call(
            "remove_component",
            &json!({"id":"camera","kind":"joint"}),
            &mut fixture.state,
        )
        .unwrap();
        assert!(joint(&fixture).is_none());
        assert!(fixture.state.scene.as_mut().unwrap().undo());
        assert_eq!(joint(&fixture), Some(merged));
    }

    #[test]
    fn acoustic_components_can_be_added_edited_and_removed_through_mcp() {
        let mut fixture = TempProject::new();
        call(
            "set_component",
            &json!({
                "id":"camera",
                "kind":"acoustic_shape",
                "merge":false,
                "value":{"shape":"sphere","radius":2.0,"group":"hall","role":"proxy"}
            }),
            &mut fixture.state,
        )
        .unwrap();
        call(
            "set_component",
            &json!({
                "id":"camera",
                "kind":"acoustic_probes",
                "merge":false,
                "value":{"half_extents":[3.0,2.0,4.0],"spacing":1.5,"height":1.0}
            }),
            &mut fixture.state,
        )
        .unwrap();
        call(
            "set_component",
            &json!({
                "id":"camera",
                "kind":"acoustic_shape",
                "value":{"shape":"capsule","radius":1.25,"height":2.5}
            }),
            &mut fixture.state,
        )
        .unwrap();

        let object = fixture
            .state
            .scene
            .as_ref()
            .unwrap()
            .object("camera")
            .unwrap();
        let shape = object.acoustic_shape.as_ref().unwrap();
        assert_eq!(shape.shape, engine_scene::AcousticShapeKind::Capsule);
        assert_eq!(shape.radius, 1.25);
        assert_eq!(shape.height, 2.5);
        assert_eq!(shape.group, "hall");
        assert_eq!(shape.role, Some(engine_scene::AcousticShapeRole::Proxy));
        assert_eq!(
            object.acoustic_probes.unwrap().half_extents,
            [3.0, 2.0, 4.0]
        );

        for kind in ["acoustic_shape", "acoustic_probes"] {
            call(
                "remove_component",
                &json!({"id":"camera","kind":kind}),
                &mut fixture.state,
            )
            .unwrap();
        }
        let object = fixture
            .state
            .scene
            .as_ref()
            .unwrap()
            .object("camera")
            .unwrap();
        assert!(object.acoustic_shape.is_none());
        assert!(object.acoustic_probes.is_none());
    }

    struct TempProject {
        root: PathBuf,
        state: EditorState,
    }

    impl TempProject {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let parent = std::env::temp_dir().join(format!(
                "rve-mcp-edit-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&parent).unwrap();
            let root = create_project("Fixture", &parent).unwrap();
            let mut state = EditorState::new(None);
            let project = OpenProject::open(&root).unwrap();
            let path = project.settings.starting_scene().unwrap();
            let source = project.read_text(path).unwrap();
            let scene = crate::scene_edit::EditorScene::parse(
                VirtualPath::parse(path).unwrap(),
                &source,
                project.prefab_loader(),
            )
            .unwrap();
            state.project = Some(project);
            state.scene = Some(scene);
            Self {
                root: parent,
                state,
            }
        }
    }

    impl Drop for TempProject {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn set_component_merges_fields_and_invalid_values_leave_the_document_unchanged() {
        let mut fixture = TempProject::new();
        let before = serde_json::to_value(
            fixture
                .state
                .scene
                .as_ref()
                .unwrap()
                .object("camera")
                .unwrap()
                .transform,
        )
        .unwrap();
        call(
            "set_component",
            &json!({"id":"camera","kind":"transform","value":{"position":[3.0,4.0,5.0]}}),
            &mut fixture.state,
        )
        .unwrap();
        let after = serde_json::to_value(
            fixture
                .state
                .scene
                .as_ref()
                .unwrap()
                .object("camera")
                .unwrap()
                .transform,
        )
        .unwrap();
        assert_eq!(after["position"], json!([3.0, 4.0, 5.0]));
        assert_eq!(after["scale"], before["scale"]);

        let document = fixture
            .state
            .scene
            .as_ref()
            .unwrap()
            .document()
            .to_toml()
            .unwrap();
        let error = call(
            "set_component",
            &json!({"id":"camera","kind":"transform","value":{"position":["bad",0,0]}}),
            &mut fixture.state,
        )
        .unwrap_err();
        assert!(error.contains("invalid Transform component"));
        assert_eq!(
            fixture
                .state
                .scene
                .as_ref()
                .unwrap()
                .document()
                .to_toml()
                .unwrap(),
            document
        );
    }

    #[test]
    fn lod_group_switches_to_screen_size_and_refuses_mixed_thresholds() {
        let mut fixture = TempProject::new();
        let model = "models/cube.fbx";
        for (kind, value) in [
            ("mesh_renderer", json!({"model": model})),
            (
                "lod_group",
                json!({"levels": [{"model": model, "distance": 10.0}], "cull_distance": 20.0}),
            ),
        ] {
            call(
                "set_component",
                &json!({"id": "camera", "kind": kind, "value": value}),
                &mut fixture.state,
            )
            .unwrap();
        }
        let screen = json!({
            "mode": "screen_size",
            "levels": [{"model": model, "screen_size": 0.5}],
            "cull_screen_size": 0.1
        });
        // Слияние сохраняет cull_distance прежнего режима.
        let error = call(
            "set_component",
            &json!({"id": "camera", "kind": "lod_group", "value": screen.clone()}),
            &mut fixture.state,
        )
        .unwrap_err();
        assert!(error.contains("cull_distance"), "{error}");
        call(
            "set_component",
            &json!({"id": "camera", "kind": "lod_group", "merge": false, "value": screen}),
            &mut fixture.state,
        )
        .unwrap();
        let scene = fixture.state.scene.as_ref().unwrap();
        let group = scene.object("camera").unwrap().lod_group.clone().unwrap();
        assert_eq!(group.mode, engine_scene::LodMode::ScreenSize);
        assert_eq!(group.levels[0].screen_size, Some(0.5));
        assert_eq!(group.cull_distance, None);
    }

    #[test]
    fn audio_zone_merge_replaces_a_shape_when_its_kind_changes() {
        let mut fixture = TempProject::new();
        call(
            "set_component",
            &json!({
                "id":"camera",
                "kind":"audio_zone",
                "value":{"shape":{"kind":"box","half_extents":[1.0,2.0,3.0]}}
            }),
            &mut fixture.state,
        )
        .unwrap();

        call(
            "set_component",
            &json!({
                "id":"camera",
                "kind":"audio_zone",
                "value":{"shape":{"kind":"sphere","radius":2.0}}
            }),
            &mut fixture.state,
        )
        .unwrap();

        let zone = fixture
            .state
            .scene
            .as_ref()
            .unwrap()
            .object("camera")
            .unwrap()
            .audio_zone
            .as_ref()
            .unwrap();
        assert_eq!(
            zone.shape,
            engine_scene::AudioZoneShape::Sphere { radius: 2.0 }
        );
    }

    #[test]
    fn invalid_audio_zone_mcp_values_return_errors_without_changing_the_scene() {
        let mut fixture = TempProject::new();
        let before = fixture
            .state
            .scene
            .as_ref()
            .unwrap()
            .document()
            .to_toml()
            .unwrap();
        let over_limit = (0..=engine_scene::MAX_AUDIO_ZONE_RULES)
            .map(|index| {
                json!({
                    "event":format!("/audio/event-{index}.rvesound"),
                    "per_minute":1.0,
                    "burst":1,
                    "height":0.0
                })
            })
            .collect::<Vec<_>>();
        let invalid_values = [
            json!({"shape":{"kind":"sphere","radius":1.0,"unknown":true}}),
            json!({"rules":over_limit}),
            // A finite JSON number outside f32's range exercises the non-finite scene value path.
            json!({"shape":{"kind":"sphere","radius":1e300}}),
        ];
        for value in invalid_values {
            assert!(
                call(
                    "set_component",
                    &json!({
                        "id":"camera",
                        "kind":"audio_zone",
                        "merge":false,
                        "value":value
                    }),
                    &mut fixture.state,
                )
                .is_err()
            );
            assert_eq!(
                fixture
                    .state
                    .scene
                    .as_ref()
                    .unwrap()
                    .document()
                    .to_toml()
                    .unwrap(),
                before
            );
        }
        assert!(serde_json::from_str::<Value>(r#"{"radius":NaN}"#).is_err());
    }

    #[test]
    fn set_static_marks_the_object_and_rejects_bad_arguments() {
        let mut fixture = TempProject::new();
        let is_static = |fixture: &TempProject| {
            fixture
                .state
                .scene
                .as_ref()
                .unwrap()
                .object("camera")
                .unwrap()
                .is_static
        };
        assert!(call("set_static", &json!({"id":"camera"}), &mut fixture.state).is_err());
        assert!(
            call(
                "set_static",
                &json!({"id":"camera","static":true,"children":"yes"}),
                &mut fixture.state
            )
            .is_err()
        );
        assert!(!is_static(&fixture));

        let result = call(
            "set_static",
            &json!({"id":"camera","static":true}),
            &mut fixture.state,
        )
        .unwrap();
        assert_eq!(result, json!({"id":"camera","static":true}));
        assert!(is_static(&fixture));
    }

    #[test]
    fn one_mcp_edit_is_one_undo_step_and_can_be_redone() {
        let mut fixture = TempProject::new();
        let initial = fixture
            .state
            .scene
            .as_ref()
            .unwrap()
            .document()
            .to_toml()
            .unwrap();
        call(
            "set_component",
            &json!({"id":"camera","kind":"transform","value":{"position":[3.0,4.0,5.0]}}),
            &mut fixture.state,
        )
        .unwrap();
        let changed = fixture
            .state
            .scene
            .as_ref()
            .unwrap()
            .document()
            .to_toml()
            .unwrap();
        assert_ne!(changed, initial);
        call("undo", &json!({}), &mut fixture.state).unwrap();
        assert_eq!(
            fixture
                .state
                .scene
                .as_ref()
                .unwrap()
                .document()
                .to_toml()
                .unwrap(),
            initial
        );
        call("redo", &json!({}), &mut fixture.state).unwrap();
        assert_eq!(
            fixture
                .state
                .scene
                .as_ref()
                .unwrap()
                .document()
                .to_toml()
                .unwrap(),
            changed
        );
    }

    #[test]
    fn scene_edits_are_rejected_during_play() {
        let mut fixture = TempProject::new();
        fixture.state.scene = Some(crate::scene_edit::EditorScene::new_untitled().unwrap());
        fixture.state.play = Some(
            crate::play::PlaySession::start(
                fixture.state.scene.as_ref().unwrap().view(),
                None,
                |_| Ok(String::new()),
            )
            .unwrap(),
        );
        let before = fixture
            .state
            .scene
            .as_ref()
            .unwrap()
            .document()
            .to_toml()
            .unwrap();
        let error = call(
            "set_component",
            &json!({"id":"camera","kind":"transform","value":{"position":[1,2,3]}}),
            &mut fixture.state,
        )
        .unwrap_err();
        assert!(error.contains("during Play"));
        assert!(
            call("terrain_brush", &brush_args("camera"), &mut fixture.state)
                .unwrap_err()
                .contains("during Play")
        );
        assert_eq!(
            fixture
                .state
                .scene
                .as_ref()
                .unwrap()
                .document()
                .to_toml()
                .unwrap(),
            before
        );
    }
}
