use crate::app::EditorApp;
use engine_mcp::{Permission, ToolSpec};
use serde_json::{Value, json};
use std::path::Path;

pub(super) fn tool_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec::new(
            "build_scripts",
            "Start the configured heavy-scripts build in the background and return immediately.",
            json!({"type":"object","properties":{},"additionalProperties":false}),
            Permission::Build,
        ),
        ToolSpec::new(
            "build_player",
            "Start a player build in the requested output directory and return immediately. Set with_server to also ship the dedicated rve-server executable.",
            json!({"type":"object","properties":{"output_dir":{"type":"string"},"with_server":{"type":"boolean"}},"required":["output_dir"],"additionalProperties":false}),
            Permission::Build,
        ),
        ToolSpec::new(
            "build_status",
            "Return the current or last scripts/player build state and the last 100 output lines.",
            json!({"type":"object","properties":{},"additionalProperties":false}),
            Permission::Build,
        ),
        ToolSpec::new(
            "bake_acoustics",
            "Start a Steam Audio bake for the open scene in the background.",
            json!({"type":"object","properties":{},"additionalProperties":false}),
            Permission::Build,
        ),
        ToolSpec::new(
            "acoustic_bake_status",
            "Return the current Steam Audio bake status and progress.",
            json!({"type":"object","properties":{},"additionalProperties":false}),
            Permission::Build,
        ),
        ToolSpec::new(
            "bake_navigation",
            "Start a background navigation mesh bake for the open scene. The scene needs a [navigation] section.",
            json!({"type":"object","properties":{},"additionalProperties":false}),
            Permission::Build,
        ),
        ToolSpec::new(
            "cancel_navigation_bake",
            "Cancel the running navigation bake; the previous mesh file stays.",
            json!({"type":"object","properties":{},"additionalProperties":false}),
            Permission::Build,
        ),
        ToolSpec::new(
            "navigation_bake_status",
            "Return the current or last navigation bake status.",
            json!({"type":"object","properties":{},"additionalProperties":false}),
            Permission::Build,
        ),
    ]
}

fn navigation_status(app: &mut EditorApp) -> Value {
    use crate::nav_bake::NavBakeStatus;
    match app.mcp_state_mut().nav_bake.status() {
        NavBakeStatus::Idle => json!({"status": "idle"}),
        NavBakeStatus::Running => json!({"status": "running"}),
        NavBakeStatus::Succeeded(polygons) => {
            json!({"status": "succeeded", "polygons": polygons})
        }
        NavBakeStatus::Cancelled => json!({"status": "cancelled"}),
        NavBakeStatus::Failed(error) => json!({"status": "failed", "error": error}),
    }
}

pub(super) fn call(app: &mut EditorApp, tool: &str, arguments: &Value) -> Result<Value, String> {
    match tool {
        "build_scripts" => {
            let status = app.mcp_start_scripts_build()?;
            Ok(json!({"status": status}))
        }
        "build_player" => {
            let output = arguments
                .get("output_dir")
                .and_then(Value::as_str)
                .ok_or_else(|| "output_dir must be a path string".to_owned())?;
            let with_server = match arguments.get("with_server") {
                Some(value) => value
                    .as_bool()
                    .ok_or_else(|| "with_server must be a boolean".to_owned())?,
                None => false,
            };
            app.mcp_start_build(Path::new(output), with_server)?;
            Ok(json!({"status": "running", "output_dir": output}))
        }
        "build_status" => {
            let state = app.mcp_state_mut();
            let status = if state.build.is_some() || state.scripts_job.is_some() {
                "running"
            } else {
                match state.build_succeeded {
                    Some(true) => "succeeded",
                    Some(false) => "failed",
                    None => "idle",
                }
            };
            Ok(json!({
                "status": status,
                "output_tail": state.build_output_tail,
            }))
        }
        "bake_acoustics" => {
            app.mcp_start_acoustic_bake()?;
            Ok(json!({"status": "running"}))
        }
        "acoustic_bake_status" => {
            use crate::acoustic_bake::AcousticBakeStatus;
            let result = match app.mcp_acoustic_bake_status() {
                AcousticBakeStatus::Idle => json!({"status": "idle"}),
                AcousticBakeStatus::UpToDate => json!({"status": "up_to_date"}),
                AcousticBakeStatus::Running(progress) => {
                    json!({"status": "running", "progress": progress})
                }
                AcousticBakeStatus::Cancelling => json!({"status": "cancelling"}),
                AcousticBakeStatus::Succeeded => json!({"status": "succeeded"}),
                AcousticBakeStatus::Cancelled => json!({"status": "cancelled"}),
                AcousticBakeStatus::Failed(error) => {
                    json!({"status": "failed", "error": error})
                }
                AcousticBakeStatus::Unavailable(reason) => {
                    json!({"status": "unavailable", "reason": reason})
                }
            };
            Ok(result)
        }
        "bake_navigation" => {
            crate::nav_bake::start(app.mcp_state_mut())?;
            Ok(navigation_status(app))
        }
        "cancel_navigation_bake" => {
            app.mcp_state_mut().nav_bake.cancel();
            Ok(navigation_status(app))
        }
        "navigation_bake_status" => Ok(navigation_status(app)),
        _ => Err(format!("unknown Build tool: {tool}")),
    }
}

#[cfg(test)]
mod tests {
    use super::call;
    use crate::app::EditorApp;
    use crate::state::EditorState;
    use serde_json::json;

    #[test]
    fn build_player_rejects_a_non_boolean_with_server() {
        let mut app = EditorApp::new_for_mcp_tests_with_state(EditorState::new(None));

        let error = call(
            &mut app,
            "build_player",
            &json!({"output_dir": "out", "with_server": "yes"}),
        )
        .unwrap_err();
        assert_eq!(error, "with_server must be a boolean");
    }

    #[test]
    fn navigation_bake_needs_a_project_and_reports_idle_status() {
        let mut app = EditorApp::new_for_mcp_tests_with_state(EditorState::new(None));
        assert_eq!(
            call(&mut app, "bake_navigation", &json!({})).unwrap_err(),
            "open a project before baking navigation"
        );
        for tool in ["cancel_navigation_bake", "navigation_bake_status"] {
            assert_eq!(
                call(&mut app, tool, &json!({})).unwrap(),
                json!({"status": "idle"})
            );
        }
    }

    #[test]
    fn build_status_returns_last_result_and_output_tail() {
        let mut state = EditorState::new(None);
        state.build_output_tail = vec!["one".to_owned(), "two".to_owned()];
        state.build_succeeded = Some(false);
        let mut app = EditorApp::new_for_mcp_tests_with_state(state);

        let result = call(&mut app, "build_status", &json!({})).unwrap();
        assert_eq!(result["status"], "failed");
        assert_eq!(result["output_tail"], json!(["one", "two"]));
    }
}
