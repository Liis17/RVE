use crate::{
    state::EditorState,
    terrain_edit::GeneratorState,
    terrain_generate::{Input, Kind, Status},
};
use engine_mcp::{Permission, ToolSpec};
use serde_json::{Value, json};

pub(super) fn tool_specs() -> Vec<ToolSpec> {
    let target = json!({"path":{"type":"string","description":"Terrain manifest path relative to Assets; mutually exclusive with object."},"object":{"type":"string","description":"Scene object id with a loaded terrain; mutually exclusive with path."}});
    let mut apply = target.clone();
    apply["action"] =
        json!({"type":"string","enum":["set","apply","apply_layers","apply_foliage"]});
    apply["settings"] = json!({"type":"object","description":"Partial GeneratorSettings JSON. Objects merge recursively; layers and foliage replace whole arrays (empty clears). grid:null restores the bounding grid of existing chunks. Changing base.kind replaces the base object, using defaults for omitted fields; heightmap requires path. Unknown fields and invalid values reject the entire update. One Undo step."});
    vec![
        ToolSpec::new(
            "terrain_generate",
            "Atomically set generator settings or start an asynchronous apply without confirmation. Requires EditScene and stopped Play. Rejects active jobs and modals; partial applies require rules. Returns a job id and overwritten/created/removed counts with estimated bytes.",
            json!({"type":"object","properties":apply,"required":["action"],"additionalProperties":false,"oneOf":[{"required":["path"]},{"required":["object"]}]}),
            Permission::EditScene,
        ),
        ToolSpec::new(
            "terrain_generate_status",
            "Read effective settings, resolved grid, generation state, stage, progress and the last apply id and result. Available during modals. Supply exactly one terrain path or object id.",
            json!({"type":"object","properties":target,"additionalProperties":false,"oneOf":[{"required":["path"]},{"required":["object"]}]}),
            Permission::Read,
        ),
        ToolSpec::new(
            "terrain_generate_cancel",
            "Cancel calculation for the supplied terrain. Available during the progress modal with EditScene permission. Cannot cancel GPU uploading or completed work.",
            json!({"type":"object","properties":target,"additionalProperties":false,"oneOf":[{"required":["path"]},{"required":["object"]}]}),
            Permission::EditScene,
        ),
    ]
}

fn merge(base: &mut Value, patch: &Value) {
    if let (Some(base), Some(patch)) = (base.as_object_mut(), patch.as_object()) {
        for (key, value) in patch {
            if let Some(current) = base.get_mut(key) {
                merge(current, value);
            } else {
                base.insert(key.clone(), value.clone());
            }
        }
    } else {
        *base = patch.clone();
    }
}

pub(super) fn call(tool: &str, args: &Value, state: &mut EditorState) -> Result<Value, String> {
    state.terrain_generate.finish_tracking();
    let project = state.project.as_ref().ok_or("no project is open")?;
    let root = project.assets_dir.root().to_owned();
    let path = match (args.get("path"), args.get("object")) {
        (Some(path), None) => {
            let path = path.as_str().ok_or("path must be a string")?;
            let resolved = super::paths::resolve_asset_file(&project.root, path)?;
            let relative = resolved
                .strip_prefix(root.canonicalize().map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
            engine_files::VirtualPath::parse(&relative.to_string_lossy().replace('\\', "/"))
                .map_err(|e| e.to_string())?
                .to_string()
        }
        (None, Some(id)) => state
            .scene
            .as_ref()
            .ok_or("no scene is open")?
            .terrain_for_object(id.as_str().ok_or("object must be a string")?)
            .ok_or("object has no loaded terrain")?
            .path()
            .to_owned(),
        _ => return Err("provide exactly one of path or object".into()),
    };
    if tool != "terrain_generate_status" && state.is_playing() {
        return Err("terrain generation is unavailable during Play".into());
    }
    let scene = state.scene.as_mut().ok_or("no scene is open")?;
    let slot = scene.load_terrain_path(&root, &path)?;
    if tool == "terrain_generate_cancel" {
        if state.terrain_generate.last_apply_slot != Some(slot) {
            return Err("no calculation is running for this terrain".into());
        }
        if !matches!(
            state.terrain_generate.status(),
            Status::Running { .. } | Status::Cancelling
        ) {
            return Err("nothing to cancel: calculation is finished or uploading".into());
        }
        state.terrain_generate.cancel();
        return Ok(json!({"cancel_requested":true,"job_id":state.terrain_generate.last_apply_id}));
    }
    let entry = scene.terrains().by_slot(slot).unwrap();
    let settings = entry.generator().settings();
    if tool == "terrain_generate_status" {
        let input = Input::capture(scene, slot, root);
        let validation_error = input.as_ref().err().map(String::as_str);
        let manager = &state.terrain_generate;
        let applies = manager.last_apply_slot == Some(slot);
        let relevant = manager.modal_slot == Some(slot) || manager.window_slot() == Some(slot);
        let current = if relevant {
            manager.status()
        } else {
            &Status::Idle
        };
        let (mut status, mut stage, mut progress, mut error) = match current {
            Status::Idle => ("idle", "idle", 0.0, None),
            Status::Previewing { stage, fraction } => ("previewing", *stage, *fraction, None),
            Status::PreviewReady { .. } => ("preview_ready", "preview", 1.0, None),
            Status::Running {
                stage, fraction, ..
            } => ("running", *stage, *fraction, None),
            Status::Cancelling => ("running", "cancelling", 0.0, None),
            Status::Done(_) if manager.modal_slot.is_some() => (
                "uploading",
                "uploading",
                manager
                    .upload_progress
                    .map_or(0.0, |(done, total, _)| done as f32 / total.max(1) as f32),
                None,
            ),
            Status::Done(_) => ("done", "done", 1.0, None),
            Status::Failed(error) => ("failed", "failed", 0.0, Some(error.as_str())),
        };
        let steep = match current {
            Status::PreviewReady { steep_vertices, .. } => Some(*steep_vertices),
            Status::Done(summary) => Some(summary.steep_vertices),
            _ => None,
        };
        if let Some(message) = validation_error {
            status = "failed";
            stage = "validation";
            error = Some(message);
            progress = 0.0;
        }
        if applies && error.is_none() {
            error = manager.last_apply_error.as_deref();
        }
        if applies
            && matches!(current, Status::Idle)
            && let Some(result) = &manager.last_apply_result
        {
            if result == "done" {
                status = "done";
                stage = "done";
                progress = 1.0;
            }
            if result == "failed" {
                status = "failed";
                stage = "failed";
            }
        }
        if let Some(message) = entry.render_error() {
            status = "failed";
            stage = "uploading";
            error = Some(message);
            progress = 0.0;
        }
        let effective = settings.as_ref().ok().map(|settings| {
            let mut value = serde_json::to_value(settings).unwrap();
            match &settings.base {
                engine_terrain_gen::BaseSettings::Noise(_) => {}
                engine_terrain_gen::BaseSettings::Heightmap(base) => {
                    value["base"]["detail"] = json!(base.detail);
                    value["base"]["raw_size"] = json!(base.raw_size);
                    value["base"]["raw_endian"] = json!(base.raw_endian);
                }
                engine_terrain_gen::BaseSettings::Geo(base) => {
                    value["base"]["detail"] = json!(base.detail);
                }
            }
            if let Ok(input) = &input {
                value["grid"] = json!(input.grid());
            }
            value
        });
        return Ok(
            json!({"settings":effective,"grid":input.as_ref().ok().map(Input::grid),"state":status,"stage":stage,"progress":progress.clamp(0.0,1.0),"last_error":error,"steep_road_vertices":steep,"last_apply":if applies {json!({"job_id":manager.last_apply_id,"finished":manager.last_apply_result.is_some(),"result":manager.last_apply_result,"steep_road_vertices":manager.last_apply_steep})} else {Value::Null}}),
        );
    }
    let settings = settings?;
    if state.terrain_generate.is_applying() || state.terrain_generate.modal_open() {
        return Err("terrain job or editor modal is active".into());
    }
    match super::read::required_string(args, "action")? {
        "set" => {
            let patch = args
                .get("settings")
                .filter(|v| v.is_object())
                .ok_or("settings must be an object")?;
            let mut value = serde_json::to_value(settings).map_err(|e| e.to_string())?;
            if let Some(kind) = patch.pointer("/base/kind")
                && value.pointer("/base/kind") != Some(kind)
            {
                value["base"] = json!({});
            }
            merge(&mut value, patch);
            let settings: engine_terrain_gen::GeneratorSettings = serde_json::from_value(value)
                .map_err(|e| {
                    format!(
                        "settings {:?}: {e}",
                        patch.as_object().unwrap().keys().collect::<Vec<_>>()
                    )
                })?;
            settings.validate()?;
            settings.validate_rules(entry.terrain().desc())?;
            scene.set_terrain_generator_by_path(
                &path,
                GeneratorState::Loaded(settings.clone()),
                None,
            )?;
            state.terrain_generate.cancel_preview();
            Ok(json!({"settings":settings}))
        }
        action @ ("apply" | "apply_layers" | "apply_foliage") => {
            let kind = match action {
                "apply_layers" => Kind::Layers,
                "apply_foliage" => Kind::Foliage,
                _ => Kind::Generate,
            };
            if kind == Kind::Layers && settings.layers.is_empty() {
                return Err("layers: at least one rule is required".into());
            }
            if kind == Kind::Foliage && settings.foliage.is_empty() {
                return Err("foliage: at least one rule is required".into());
            }
            let input = Input::capture(scene, slot, root)?;
            let summary = state.terrain_generate.start(scene, input, kind)?;
            Ok(
                json!({"job_id":state.terrain_generate.last_apply_id,"overwritten":summary.overwritten,"created":summary.created,"removed":summary.removed,"estimated_bytes":summary.estimated_bytes}),
            )
        }
        _ => Err("action must be set, apply, apply_layers or apply_foliage".into()),
    }
}
