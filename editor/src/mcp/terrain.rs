use crate::{
    state::EditorState,
    terrain_edit::GeneratorState,
    terrain_generate::{Input, Kind, Status},
    terrain_geo_import::{self, Status as ImportStatus, Target},
};
use engine_mcp::{Permission, Permissions, ToolSpec};
use engine_terrain_gen::{GeoClass, LatLon};
use serde_json::{Value, json};
use std::path::PathBuf;

pub(super) fn tool_specs() -> Vec<ToolSpec> {
    let target = json!({"path":{"type":"string","description":"Terrain manifest path relative to Assets; mutually exclusive with object."},"object":{"type":"string","description":"Scene object id with a loaded terrain; mutually exclusive with path."}});
    let mut apply = target.clone();
    apply["action"] =
        json!({"type":"string","enum":["set","apply","apply_layers","apply_foliage"]});
    let mut import = target.clone();
    import["files"] = json!({"type":"array","items":{"type":"string"},"maxItems":16,"description":"Absolute paths of GeoTIFF height files in one coordinate system. Where files overlap, the first one with data wins. May be omitted when osm is given."});
    import["osm"] =
        json!({"type":"string","description":"Absolute path of an .osm or .osm.pbf file."});
    import["center"] = json!({"type":"object","properties":{"lat":{"type":"number","minimum":-80,"maximum":84},"lon":{"type":"number","minimum":-180,"maximum":180}},"required":["lat","lon"],"additionalProperties":false,"description":"Center of the area in WGS84 degrees. Default: center of the height files."});
    import["size_km"] = json!({"type":"number","minimum":1,"maximum":200,"description":"Side of the square area in kilometres. Default: covers the terrain grid at the current geo.scale and geo.offset."});
    import["output"] = json!({"type":"string","description":"Path of the .rvegeo file relative to Assets; its folder must exist."});
    import["overwrite"] = json!({"type":"boolean","description":"Allow replacing an existing file; Undo does not restore its old content. Default: false."});
    apply["settings"] = json!({"type":"object","description":"Partial GeneratorSettings JSON. Objects merge recursively; layers and foliage replace whole arrays (empty clears). grid:null restores the bounding grid of existing chunks. Changing base.kind replaces the base object, using defaults for omitted fields; heightmap requires path, and geo requires the geo section. geo places a .rvegeo area made by terrain_geo_import: path, scale (terrain metres per real metre), height_scale (null follows scale), base_height (real height at Y = 0), offset [x, z] in real metres and roads {enabled, width_scale, smoothing, slope, reach}; geo:null removes it. Rules accept areas and exclude_areas, lists of forest, scrub, grass, farmland, water, wetland, sand, rock, urban, building, road, track, path and railway; layer rules also accept area_falloff in metres. Unknown fields and invalid values reject the entire update. One Undo step."});
    vec![
        ToolSpec::new(
            "terrain_generate",
            "Atomically set generator settings or start an asynchronous apply without confirmation. Requires EditScene and stopped Play. Rejects active jobs and modals, and applies during a real-world import; partial applies require rules. Returns a job id and overwritten/created/removed counts with estimated bytes.",
            json!({"type":"object","properties":apply,"required":["action"],"additionalProperties":false,"oneOf":[{"required":["path"]},{"required":["object"]}]}),
            Permission::EditScene,
        ),
        ToolSpec::new(
            "terrain_generate_status",
            "Read effective settings, resolved grid, generation state, stage, progress and the last apply id and result. steep_road_vertices counts vertices beside graded roads that are steeper than geo.roads.slope. geo_import is null or the running or last terrain_geo_import of this terrain: job_id, output, state (running, cancelling, cancelled, failed or done), progress, error, and after success report (filled_percent, skipped, objects per class), settings_error when the generator settings were left alone, and the required attribution of OSM data. Available during modals. Supply exactly one terrain path or object id.",
            json!({"type":"object","properties":target,"additionalProperties":false,"oneOf":[{"required":["path"]},{"required":["object"]}]}),
            Permission::Read,
        ),
        ToolSpec::new(
            "terrain_generate_cancel",
            "Cancel a real-world import or calculation for the supplied terrain. Available during the progress modal with EditScene permission. Cannot cancel GPU uploading, an import that is already writing its file, or completed work.",
            json!({"type":"object","properties":target,"additionalProperties":false,"oneOf":[{"required":["path"]},{"required":["object"]}]}),
            Permission::EditScene,
        ),
        ToolSpec::new(
            "terrain_geo_import",
            "Start an asynchronous import of real heights and OpenStreetMap objects from local files into a .rvegeo asset. Requires Assets and EditScene and stopped Play; rejects active jobs and modals. Source files are not copied. On success one Undo step sets geo.path and, with heights, geo.base_height to the lowest point and base.kind to geo, with weaker erosion if erosion had its defaults. If the scene, terrain or generator settings change meanwhile, the file is kept and the settings are left alone. Returns a job id; poll terrain_generate_status and cancel with terrain_generate_cancel.",
            json!({"type":"object","properties":import,"required":["output"],"additionalProperties":false,"oneOf":[{"required":["path"]},{"required":["object"]}]}),
            Permission::Assets,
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

/// Description of the running or the last import for the status tool.
fn import_status(state: &EditorState, target: Target) -> Value {
    let Some(current) = state.terrain_geo_import.current_for(target) else {
        return Value::Null;
    };
    let (name, progress, error) = match &current.status {
        ImportStatus::Running(progress) => ("running", *progress, None),
        ImportStatus::Cancelling => ("cancelling", 0.0, None),
        ImportStatus::Cancelled => ("cancelled", 0.0, None),
        ImportStatus::Failed(error) => ("failed", 0.0, Some(error)),
        ImportStatus::Done { .. } => ("done", 1.0, None),
    };
    let mut value = json!({"job_id":current.id,"output":current.output.as_str(),"state":name,"progress":progress,"error":error});
    if let ImportStatus::Done {
        report,
        osm,
        settings_error,
        ..
    } = &current.status
    {
        let objects: serde_json::Map<_, _> = GeoClass::ALL
            .iter()
            .zip(report.objects)
            .map(|(class, count)| (format!("{class:?}").to_lowercase(), json!(count)))
            .collect();
        value["report"] = json!({"filled_percent":report.filled_percent,"skipped":report.skipped,"objects":objects});
        value["settings_error"] = json!(settings_error);
        value["attribution"] = json!(osm.then_some("© OpenStreetMap contributors"));
    }
    value
}

fn import_request(args: &Value) -> Result<terrain_geo_import::Request, String> {
    let heights = match args.get("files") {
        None | Some(Value::Null) => Vec::new(),
        Some(files) => files
            .as_array()
            .ok_or("files must be an array")?
            .iter()
            .map(|file| file.as_str().map(PathBuf::from))
            .collect::<Option<_>>()
            .ok_or("each files item must be a path string")?,
    };
    let center = match args.get("center") {
        None | Some(Value::Null) => None,
        Some(center) => {
            let axis = |name: &str| {
                let value = center.get(name).and_then(Value::as_f64);
                value.ok_or_else(|| format!("center.{name} must be a number"))
            };
            Some(LatLon {
                lat: axis("lat")?,
                lon: axis("lon")?,
            })
        }
    };
    let size_km = match args.get("size_km") {
        None | Some(Value::Null) => None,
        Some(size) => Some(size.as_f64().ok_or("size_km must be a number")?),
    };
    Ok(terrain_geo_import::Request {
        heights,
        osm: super::read::optional_string(args, "osm")?.map(PathBuf::from),
        center,
        size_km,
        output: super::read::required_string(args, "output")?.to_owned(),
        overwrite: super::read::optional_bool(args, "overwrite")?.unwrap_or(false),
    })
}

pub(super) fn call(
    tool: &str,
    args: &Value,
    state: &mut EditorState,
    permissions: Permissions,
) -> Result<Value, String> {
    if tool == "terrain_geo_import" && !permissions.allows(Permission::EditScene) {
        return Err(format!(
            "permission '{}' is disabled",
            Permission::EditScene.flag()
        ));
    }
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
    let target = Target::new(scene, slot);
    if tool == "terrain_geo_import" {
        let id = terrain_geo_import::start(state, slot, import_request(args)?)?;
        let current = state.terrain_geo_import.current_for(target).unwrap();
        return Ok(json!({"job_id":id,"output":current.output.as_str()}));
    }
    if tool == "terrain_generate_cancel" {
        let import = &mut state.terrain_geo_import;
        if import.is_running()
            && let Some(id) = import.current_for(target).map(|current| current.id)
        {
            return if import.cancel() {
                Ok(json!({"cancel_requested":true,"job_id":id}))
            } else {
                Err("nothing to cancel: the import is already cancelled or writing its file".into())
            };
        }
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
            json!({"settings":effective,"grid":input.as_ref().ok().map(Input::grid),"state":status,"stage":stage,"progress":progress.clamp(0.0,1.0),"last_error":error,"steep_road_vertices":steep,"geo_import":import_status(state, target),"last_apply":if applies {json!({"job_id":manager.last_apply_id,"finished":manager.last_apply_result.is_some(),"result":manager.last_apply_result,"steep_road_vertices":manager.last_apply_steep})} else {Value::Null}}),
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
            settings.validate_rules(entry.desc())?;
            scene.set_terrain_generator_by_path(
                &path,
                GeneratorState::Loaded(settings.clone()),
                None,
            )?;
            state.terrain_generate.cancel_preview();
            Ok(json!({"settings":settings}))
        }
        action @ ("apply" | "apply_layers" | "apply_foliage") => {
            if state.terrain_geo_import.is_running() {
                return Err("a real-world import is running".into());
            }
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
            let input = Input::for_action(scene, slot, root, kind)?;
            let (working_bytes, staging_bytes) = input.requirements(kind)?;
            let summary = state.terrain_generate.start(scene, input, kind)?;
            Ok(
                json!({"job_id":state.terrain_generate.last_apply_id,"overwritten":summary.overwritten,"created":summary.created,"removed":summary.removed,"estimated_bytes":summary.estimated_bytes,"working_bytes":working_bytes,"staging_bytes":staging_bytes}),
            )
        }
        _ => Err("action must be set, apply, apply_layers or apply_foliage".into()),
    }
}
