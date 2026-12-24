//! Concrete `DriveTargetPort` backends for `computer-drive`:
//! - [`DockerVirtualDesktopTarget`]: isolated Docker Xvfb/VNC sandbox driven via argv-safe
//!   `docker exec` + `xdotool` (no shell interpolation).
//! - [`KdeWaylandLiveTarget`]: read-only KDE Plasma Wayland geometry, window context, and
//!   non-interactive `spectacle` capture.
//! - [`DriveFrameBuffer`]: dirty-region frame diffing (`computer_drive::frame_changed`) with
//!   PNG/RGBA preview metadata for streaming to the Artifact Stage.

pub mod command;
pub mod docker;
pub mod frames;
pub mod kde;

pub use command::{CommandOutput, CommandRunner, MockCommandRunner, RecordedCommand, SystemCommandRunner};
pub use docker::{
    ContainerCaptureTool, ContainerState, DockerSandboxConfig, DockerVirtualDesktopTarget,
    normalize_keysym, validate_container_name, validate_display,
};
pub use frames::{
    DEFAULT_MAX_PREVIEW_BYTES, DriveFrameBuffer, FrameFormat, FramePreview, PNG_SIGNATURE,
    encode_rgba_png, is_png, physical_extent, png_dimensions,
};
pub use kde::{
    KdeWaylandLiveTarget, default_display_geometry, parse_kscreen_doctor_json,
    parse_kscreen_doctor_text, parse_kwin_runner_window_uuids, parse_kwin_window_info,
    strip_ansi_codes,
};

#[cfg(test)]
mod integration_tests {
    use std::sync::{Arc, Mutex};

    use computer_drive::{
        ComputerDriveCoordinator, DisplayGeometry, DriveAction, DriveError, DriveScope,
        DriveTargetKind, WindowContext,
    };
    use sql_ledger::SqlLedger;

    use super::*;

    fn new_coordinator() -> ComputerDriveCoordinator {
        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        ComputerDriveCoordinator::new(ledger).unwrap()
    }

    #[test]
    fn docker_target_enforces_kill_switch_blocked_apps_dpi_and_shell_safety() {
        let active_app = Arc::new(Mutex::new(("firefox".to_string(), "Docs".to_string())));
        let app_clone = Arc::clone(&active_app);
        let mock = Arc::new(MockCommandRunner::new(move |cmd| {
            if cmd.has_arg("getactivewindow") {
                Ok(CommandOutput::ok("42\n"))
            } else if cmd.has_arg("getwindowclassname") {
                Ok(CommandOutput::ok(format!("{}\n", app_clone.lock().unwrap().0)))
            } else if cmd.has_arg("getwindowname") {
                Ok(CommandOutput::ok(format!("{}\n", app_clone.lock().unwrap().1)))
            } else if cmd.has_arg("import") {
                Ok(CommandOutput::ok(
                    encode_rgba_png(2, 2, &[10u8; 16]).unwrap(),
                ))
            } else {
                Ok(CommandOutput::ok(Vec::new()))
            }
        }));

        let cfg = DockerSandboxConfig {
            container_name: "catbot-sandbox".into(),
            geometry: DisplayGeometry {
                display_id: 1,
                offset_x: 1920,
                offset_y: 0,
                logical_width: 1600,
                logical_height: 1000,
                scale_factor: 1.5,
            },
            ..DockerSandboxConfig::default()
        };
        let target = DockerVirtualDesktopTarget::with_runner(cfg, mock.clone()).unwrap();
        let coord = new_coordinator();
        let mut frames = DriveFrameBuffer::new(1);

        coord.start_session(
            "codemonkey".into(),
            DriveTargetKind::VirtualDesktop,
            DriveScope::VirtualSandbox {
                container_name: "catbot-sandbox".into(),
            },
            "Drive sandbox browser".into(),
        );

        // 1. Fractional DPI click translates accurately: (1920 + 0.5*1600*1.5, 0.25*1000*1.5) = (3120, 375).
        coord
            .safe_actuate(
                &target,
                &DriveAction::Click {
                    norm_x: 0.5,
                    norm_y: 0.25,
                    button: "left".into(),
                },
            )
            .unwrap();
        let click_call = mock
            .calls()
            .into_iter()
            .find(|c| c.has_arg("mousemove"))
            .unwrap();
        assert!(click_call.has_args(&["mousemove", "--sync", "3120", "375", "click", "1"]));

        // 2. Shell injection metacharacters & leading dashes in TypeText pass safely as one raw argv after `--`.
        let hostile = "--key; $(touch /tmp/pwn) `id` | rm -rf / && 'quote' \"dquote\"".to_string();
        coord
            .safe_actuate(&target, &DriveAction::TypeText { text: hostile.clone() })
            .unwrap();
        let type_call = mock
            .calls()
            .into_iter()
            .find(|c| c.has_arg("type"))
            .unwrap();
        assert_eq!(type_call.program, "docker");
        assert!(!type_call.has_arg("sh"));
        assert!(!type_call.has_arg("-c"));
        let sep = type_call.args.iter().position(|a| a == "--").unwrap();
        assert_eq!(type_call.args[sep + 1], hostile);
        assert_eq!(type_call.args.len(), sep + 2);

        // 3. Safe capture via DriveFrameBuffer records PNG preview.
        let p1 = frames.capture_via(&coord, &target).unwrap();
        assert!(p1.changed);
        assert_eq!(p1.source_format, FrameFormat::Png);
        assert_eq!((p1.width, p1.height), (Some(2), Some(2)));
        assert!(p1.data_url.is_some());
        let p2 = frames.capture_via(&coord, &target).unwrap();
        assert!(!p2.changed);

        // 4. blocked_apps blocks BOTH capture and input actuation.
        *active_app.lock().unwrap() = ("KeePassXC".into(), "Passwords.kdbx".into());
        mock.clear();
        assert!(matches!(
            coord.safe_capture(&target),
            Err(DriveError::BlockedApp(_))
        ));
        assert!(matches!(
            frames.capture_via(&coord, &target),
            Err(DriveError::BlockedApp(_))
        ));
        assert!(matches!(
            coord.safe_actuate(&target, &DriveAction::TypeText { text: "secret".into() }),
            Err(DriveError::BlockedApp(_))
        ));
        assert!(
            mock.calls()
                .iter()
                .all(|c| !c.has_arg("import") && !c.has_arg("type"))
        );

        // 5. Kill switch halts actuation immediately and calls release_all_modifiers.
        *active_app.lock().unwrap() = ("firefox".into(), "Docs".into());
        mock.clear();
        coord.halt_now("emergency stop");
        assert!(matches!(
            coord.safe_actuate(&target, &DriveAction::Scroll { delta_y: -120 }),
            Err(DriveError::Halted(_))
        ));
        assert_eq!(target.modifier_release_count(), 1);
        assert!(
            mock.calls()
                .iter()
                .any(|c| c.has_args(&["xdotool", "keyup", "Shift_L"]))
        );
    }

    #[test]
    fn kde_live_target_respects_coordinator_and_stays_read_only() {
        let mock = Arc::new(MockCommandRunner::new(|cmd| match cmd.program.as_str() {
            "kscreen-doctor" if cmd.has_arg("-j") => Ok(CommandOutput::ok(
                r#"{"outputs":[{"id":1,"enabled":true,"connected":true,"pos":{"x":0,"y":0},"size":{"width":1920,"height":1080},"scale":1.25}]}"#,
            )),
            "spectacle" => {
                let idx = cmd.args.iter().position(|a| a == "-o").unwrap();
                let png = encode_rgba_png(1, 1, &[255, 0, 0, 255]).unwrap();
                std::fs::write(&cmd.args[idx + 1], png).unwrap();
                Ok(CommandOutput::ok(Vec::new()))
            }
            _ => Ok(CommandOutput::failed(1, "unexpected")),
        }));

        let coord = new_coordinator();
        let blocked_target = KdeWaylandLiveTarget::with_runner(mock.clone())
            .with_fallback_window(WindowContext {
                app_name: "bitwarden".into(),
                window_title: "Vault".into(),
            });
        coord.start_session(
            "observer".into(),
            DriveTargetKind::LiveDesktop,
            DriveScope::FullDesktop,
            "Read screen".into(),
        );
        assert!(matches!(
            coord.safe_capture(&blocked_target),
            Err(DriveError::BlockedApp(_))
        ));

        let ok_target = KdeWaylandLiveTarget::with_runner(mock)
            .with_fallback_window(WindowContext {
                app_name: "konsole".into(),
                window_title: "CatbotV2".into(),
            });
        let mut fb = DriveFrameBuffer::new(1);
        let p = fb.capture_via(&coord, &ok_target).unwrap();
        assert!(p.changed);
        assert_eq!(p.target_kind, Some(DriveTargetKind::LiveDesktop));

        assert!(matches!(
            coord.safe_actuate(
                &ok_target,
                &DriveAction::Click {
                    norm_x: 0.5,
                    norm_y: 0.5,
                    button: "left".into()
                }
            ),
            Err(DriveError::Actuator(_))
        ));

        coord.halt_now("stop");
        assert!(matches!(
            fb.capture_via(&coord, &ok_target),
            Err(DriveError::Halted(_))
        ));
    }
}
