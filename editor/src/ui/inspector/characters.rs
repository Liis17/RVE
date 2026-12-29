//! Роли персонажей и независимые датчики.
use super::*;
use engine_scene::{CharacterProfile, LocomotionSettings, PlayerCameraMode};

pub(super) fn show(ui: &mut egui::Ui, state: &mut EditorState, object: &SceneObject) {
    let id = &object.id;
    for (kind, field, title) in [
        (
            ComponentKind::PlayerController,
            OverrideField::PlayerController,
            "Player Controller",
        ),
        (
            ComponentKind::NpcController,
            OverrideField::NpcController,
            "NPC Controller",
        ),
        (ComponentKind::Vision, OverrideField::Vision, "Vision"),
        (ComponentKind::Hearing, OverrideField::Hearing, "Hearing"),
    ] {
        let Some(mut value) = Component::read(object, kind) else {
            continue;
        };
        let sensor = matches!(kind, ComponentKind::Vision | ComponentKind::Hearing);
        let action = component_header(
            ui,
            HeaderTitle {
                text: title,
                icon: component_icon(state, kind),
            },
            id,
            mark(state, id, field.clone()),
            Some(component_menu(state, id, kind)),
            sensor
                && state
                    .scene
                    .as_ref()
                    .is_some_and(|scene| scene.origin(id).is_none()),
            |ui| {
                egui::Grid::new((id, title)).num_columns(2).show(ui, |ui| {
                    let mut response = None;
                    match &mut value {
                        Component::PlayerController(p) => {
                            ui.label("Camera");
                            ui.label(&p.camera);
                            ui.end_row();
                            choice_row(
                                ui,
                                state,
                                id,
                                "View",
                                p.mode,
                                &[
                                    (PlayerCameraMode::FirstPerson, "First person"),
                                    (PlayerCameraMode::ThirdPerson, "Third person"),
                                ],
                                |object, mode| {
                                    object.player_controller.as_mut().unwrap().mode = mode
                                },
                            );
                            numbers(
                                ui,
                                &mut response,
                                [
                                    ("Sensitivity", &mut p.sensitivity, "°/px"),
                                    ("Distance", &mut p.third_person_distance, " m"),
                                    ("Probe radius", &mut p.camera_radius, " m"),
                                    ("Return speed", &mut p.camera_return_speed, "/s"),
                                ],
                            );
                            merge_response(
                                &mut response,
                                drag_row(
                                    ui,
                                    "Initial pitch",
                                    &mut p.initial_pitch_deg,
                                    0.1,
                                    engine_scene::PlayerControllerComponent::PITCH_LIMITS,
                                    "°",
                                ),
                            );
                            merge_response(
                                &mut response,
                                vec3_row(ui, "First person", &mut p.first_person_offset, 0.01, ""),
                            );
                            merge_response(
                                &mut response,
                                vec3_row(ui, "Third person", &mut p.third_person_offset, 0.01, ""),
                            );
                            movement(ui, &mut response, &mut p.locomotion, &mut p.profile);
                        }
                        Component::NpcController(n) => {
                            section_row(ui, "Navigation");
                            numbers(
                                ui,
                                &mut response,
                                [
                                    ("Arrival radius", &mut n.arrival_radius, " m"),
                                    ("Repath interval", &mut n.repath_interval, " s"),
                                ],
                            );
                            movement(ui, &mut response, &mut n.locomotion, &mut n.profile);
                        }
                        Component::Vision(v) => {
                            numbers(
                                ui,
                                &mut response,
                                [
                                    ("Range", &mut v.range, " m"),
                                    ("Interval", &mut v.interval, " s"),
                                ],
                            );
                            merge_response(
                                &mut response,
                                drag_row(
                                    ui,
                                    "Field of view",
                                    &mut v.angle_deg,
                                    0.5,
                                    0.01..=360.,
                                    "°",
                                ),
                            );
                            merge_response(
                                &mut response,
                                vec3_row(ui, "Eye offset", &mut v.eye_offset, 0.01, ""),
                            );
                            merge_response(
                                &mut response,
                                drag_row(
                                    ui,
                                    "Speed sensitivity",
                                    &mut v.speed_sensitivity,
                                    0.01,
                                    0.0..=f32::MAX,
                                    "",
                                ),
                            );
                            merge_response(
                                &mut response,
                                drag_row(
                                    ui,
                                    "Crouch factor",
                                    &mut v.crouch_multiplier,
                                    0.01,
                                    0.0..=1.,
                                    "",
                                ),
                            );
                            merge_response(
                                &mut response,
                                drag_row(
                                    ui,
                                    "Shadow factor",
                                    &mut v.shadow_multiplier,
                                    0.01,
                                    0.0..=1.,
                                    "",
                                ),
                            );
                            ui.label("Occlusion");
                            if ui.checkbox(&mut v.occlusion, "").changed() {
                                state.edit_scene(|scene| {
                                    scene.set_component(id, Component::Vision(*v))
                                });
                            }
                            ui.end_row();
                        }
                        Component::Hearing(h) => {
                            numbers(
                                ui,
                                &mut response,
                                [
                                    ("Range", &mut h.range, " m"),
                                    ("Interval", &mut h.interval, " s"),
                                    ("Threshold", &mut h.threshold, ""),
                                ],
                            );
                            merge_response(
                                &mut response,
                                drag_row(
                                    ui,
                                    "Occluded factor",
                                    &mut h.occluded_multiplier,
                                    0.01,
                                    0.0..=1.,
                                    "",
                                ),
                            );
                        }
                        _ => unreachable!(),
                    }
                    if let Some(response) = response {
                        commit(state, id, title, &response, |object| value.apply(object));
                    }
                });
            },
        );
        if action == HeaderAction::Revert {
            revert(state, id, field);
        } else if action == HeaderAction::Remove && sensor {
            state.edit_scene(|scene| {
                scene.edit_object(id, None, |object| {
                    if kind == ComponentKind::Vision {
                        object.vision = None;
                    } else {
                        object.hearing = None;
                    }
                    Ok(())
                })
            });
        } else {
            run_menu_action(state, id, kind, action);
        }
    }
}

fn numbers<const N: usize>(
    ui: &mut egui::Ui,
    response: &mut Option<egui::Response>,
    fields: [(&str, &mut f32, &str); N],
) {
    for (label, value, suffix) in fields {
        merge_response(
            response,
            drag_row(ui, label, value, 0.01, f32::MIN_POSITIVE..=f32::MAX, suffix),
        );
    }
}

fn movement(
    ui: &mut egui::Ui,
    response: &mut Option<egui::Response>,
    l: &mut LocomotionSettings,
    profile: &mut CharacterProfile,
) {
    section_row(ui, "Movement");
    numbers(
        ui,
        response,
        [
            ("Walk", &mut l.walk_speed, " m/s"),
            ("Run", &mut l.run_speed, " m/s"),
            ("Crouch", &mut l.crouch_speed, " m/s"),
            ("Acceleration", &mut l.acceleration, " m/s²"),
            ("Braking", &mut l.braking, " m/s²"),
            ("Turn speed", &mut l.turn_speed_deg, "°/s"),
            ("Crouch time", &mut l.crouch_time, " s"),
        ],
    );
    merge_response(
        response,
        drag_row(
            ui,
            "Crouch ratio",
            &mut l.crouch_height_ratio,
            0.01,
            f32::MIN_POSITIVE..=1.,
            "",
        ),
    );
    section_row(ui, "Jump and fall");
    merge_response(
        response,
        drag_row(
            ui,
            "Windup",
            &mut l.jump_windup,
            0.005,
            0.0..=f32::MAX,
            " s",
        ),
    );
    numbers(
        ui,
        response,
        [
            ("Jump speed", &mut l.jump_speed, " m/s"),
            ("Gravity", &mut l.gravity, " m/s²"),
            ("Terminal speed", &mut l.terminal_speed, " m/s"),
            ("Heavy landing", &mut l.heavy_landing_speed, " m/s"),
        ],
    );
    section_row(ui, "Step length");
    numbers(
        ui,
        response,
        [
            ("Walk", &mut l.walk_step_length, " m"),
            ("Run", &mut l.run_step_length, " m"),
            ("Crouch", &mut l.crouch_step_length, " m"),
        ],
    );
    section_row(ui, "Animation");
    ui.label("Model");
    ui.label(profile.model.as_deref().unwrap_or("None"));
    ui.end_row();
    ui.label("Motion");
    ui.label(&profile.motion);
    ui.end_row();
    merge_response(
        response,
        drag_row(
            ui,
            "Rig height",
            &mut profile.rig_height,
            0.001,
            f32::MIN_POSITIVE..=f32::MAX,
            " m",
        )
        .on_hover_text("Height at unit scale. Affects IK reach only."),
    );
    ui.label("Brace motion");
    merge_response(
        response,
        ui.add(
            egui::TextEdit::singleline(&mut profile.brace)
                .hint_text("IK only")
                .desired_width(145.0),
        )
        .on_hover_text("Leave empty to use IK without a wall brace animation."),
    );
    ui.end_row();
}
