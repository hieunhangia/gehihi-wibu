    use super::*;

    #[test]
    fn overlay_corner_cycles_through_all_four_corners_and_wraps() {
        let start = OverlayCorner::TopRight;
        let second = start.next();
        let third = second.next();
        let fourth = third.next();
        let wrapped = fourth.next();

        assert_eq!(second, OverlayCorner::BottomRight);
        assert_eq!(third, OverlayCorner::BottomLeft);
        assert_eq!(fourth, OverlayCorner::TopLeft);
        assert_eq!(wrapped, OverlayCorner::TopRight);
    }

    #[test]
    fn overlay_corner_maps_to_avatar_anchor() {
        assert_eq!(
            OverlayCorner::TopRight.to_avatar_anchor(),
            AvatarAnchor::TopRight
        );
        assert_eq!(
            OverlayCorner::BottomRight.to_avatar_anchor(),
            AvatarAnchor::BottomRight
        );
        assert_eq!(
            OverlayCorner::BottomLeft.to_avatar_anchor(),
            AvatarAnchor::BottomLeft
        );
        assert_eq!(
            OverlayCorner::TopLeft.to_avatar_anchor(),
            AvatarAnchor::TopLeft
        );
    }

    #[test]
    fn overlay_corner_maps_to_expected_sctk_anchor() {
        assert_eq!(
            OverlayCorner::TopRight.to_anchor(),
            Anchor::TOP | Anchor::RIGHT
        );
        assert_eq!(
            OverlayCorner::BottomRight.to_anchor(),
            Anchor::BOTTOM | Anchor::RIGHT
        );
        assert_eq!(
            OverlayCorner::BottomLeft.to_anchor(),
            Anchor::BOTTOM | Anchor::LEFT
        );
        assert_eq!(
            OverlayCorner::TopLeft.to_anchor(),
            Anchor::TOP | Anchor::LEFT
        );
    }

    #[test]
    fn avatar_app_state_preserves_window_scale_across_anchor_transitions() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let temp_dir = std::env::temp_dir().join(format!(
            "gehihi_wl_test_{}_{}",
            std::process::id(),
            unique
        ));
        std::fs::create_dir_all(&temp_dir).unwrap();

        let runtime_cfg = RuntimeConfig {
            app_config: None,
            avatar_config: crate::avatar::AvatarConfig {
                avatar_dir: temp_dir.clone(),
                avatar_model: None,
            },
            voice_fx_config: voice_audio::voice_fx::VoiceFxConfig::default(),
            startup_error: None,
            tools: std::sync::Arc::new(live_session::ToolRegistry::new()),
            avatar_state_tx: None,
            preloaded_vrma: None,
        };

        let mut state = AvatarAppState::new(runtime_cfg);
        assert_eq!(state.window_scale(), theme::WindowScalePreset::OneX);

        let next = state.cycle_window_scale();
        assert_eq!(next, theme::WindowScalePreset::OnePointThreeX);

        let corner = OverlayCorner::TopRight.next();
        state.set_avatar_anchor(corner.to_avatar_anchor());
        assert_eq!(corner, OverlayCorner::BottomRight);
        assert_eq!(
            state.window_scale(),
            theme::WindowScalePreset::OnePointThreeX
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn wayland_ime_state_handles_vietnamese_preedit_commit_and_cancel() {
        let mut ime = WaylandImeState::default();
        let mut events = Vec::new();

        // Preedit before enter is ignored
        ime.on_preedit_string(Some("tie".to_string()));
        ime.on_done(&mut events);
        assert!(events.is_empty());

        // Enter -> Telex preedit sequence -> commit
        ime.on_enter();
        ime.on_preedit_string(Some("tie".to_string()));
        ime.on_done(&mut events);
        assert_eq!(
            events,
            vec![
                egui::Event::Ime(egui::ImeEvent::Enabled),
                egui::Event::Ime(egui::ImeEvent::Preedit("tie".to_string())),
            ]
        );
        assert!(ime.is_preedit_active());
        events.clear();

        // Preedit update keeps Enabled without duplicating it
        ime.on_preedit_string(Some("tiế".to_string()));
        ime.on_done(&mut events);
        assert_eq!(
            events,
            vec![egui::Event::Ime(egui::ImeEvent::Preedit("tiế".to_string()))]
        );
        events.clear();

        // Commit clears preedit and disables IME
        ime.on_commit_string(Some("tiếng".to_string()));
        ime.on_done(&mut events);
        assert_eq!(
            events,
            vec![
                egui::Event::Ime(egui::ImeEvent::Commit("tiếng".to_string())),
                egui::Event::Ime(egui::ImeEvent::Disabled),
            ]
        );
        assert!(!ime.is_preedit_active());
        events.clear();

        // Commit WITHOUT prior preedit emits Enabled -> Commit -> Disabled
        ime.on_commit_string(Some("việt".to_string()));
        ime.on_done(&mut events);
        assert_eq!(
            events,
            vec![
                egui::Event::Ime(egui::ImeEvent::Enabled),
                egui::Event::Ime(egui::ImeEvent::Commit("việt".to_string())),
                egui::Event::Ime(egui::ImeEvent::Disabled),
            ]
        );
        events.clear();

        // Commit + immediate new preedit in the same Done
        ime.on_commit_string(Some("nam ".to_string()));
        ime.on_preedit_string(Some("ơ".to_string()));
        ime.on_done(&mut events);
        assert_eq!(
            events,
            vec![
                egui::Event::Ime(egui::ImeEvent::Enabled),
                egui::Event::Ime(egui::ImeEvent::Commit("nam ".to_string())),
                egui::Event::Ime(egui::ImeEvent::Enabled),
                egui::Event::Ime(egui::ImeEvent::Preedit("ơ".to_string())),
            ]
        );
        assert!(ime.is_preedit_active());
        events.clear();

        // Cancelled preedit (empty string) clears and disables
        ime.on_preedit_string(Some(String::new()));
        ime.on_done(&mut events);
        assert_eq!(
            events,
            vec![
                egui::Event::Ime(egui::ImeEvent::Preedit(String::new())),
                egui::Event::Ime(egui::ImeEvent::Disabled),
            ]
        );
        assert!(!ime.is_preedit_active());
        events.clear();

        // Leave during active preedit clears and disables
        ime.on_preedit_string(Some("đ".to_string()));
        ime.on_done(&mut events);
        events.clear();
        ime.on_leave(&mut events);
        assert_eq!(
            events,
            vec![
                egui::Event::Ime(egui::ImeEvent::Preedit(String::new())),
                egui::Event::Ime(egui::ImeEvent::Disabled),
            ]
        );
        assert!(!ime.is_preedit_active());
    }

    #[test]
    fn map_keysym_to_egui_key_covers_editing_navigation_and_shortcuts() {
        assert_eq!(map_keysym_to_egui_key(Keysym::Return), Some(egui::Key::Enter));
        assert_eq!(
            map_keysym_to_egui_key(Keysym::KP_Enter),
            Some(egui::Key::Enter)
        );
        assert_eq!(
            map_keysym_to_egui_key(Keysym::BackSpace),
            Some(egui::Key::Backspace)
        );
        assert_eq!(
            map_keysym_to_egui_key(Keysym::Delete),
            Some(egui::Key::Delete)
        );
        assert_eq!(map_keysym_to_egui_key(Keysym::Escape), Some(egui::Key::Escape));
        assert_eq!(map_keysym_to_egui_key(Keysym::Tab), Some(egui::Key::Tab));
        assert_eq!(
            map_keysym_to_egui_key(Keysym::Left),
            Some(egui::Key::ArrowLeft)
        );
        assert_eq!(
            map_keysym_to_egui_key(Keysym::Right),
            Some(egui::Key::ArrowRight)
        );
        assert_eq!(map_keysym_to_egui_key(Keysym::Up), Some(egui::Key::ArrowUp));
        assert_eq!(
            map_keysym_to_egui_key(Keysym::Down),
            Some(egui::Key::ArrowDown)
        );
        assert_eq!(map_keysym_to_egui_key(Keysym::c), Some(egui::Key::C));
        assert_eq!(map_keysym_to_egui_key(Keysym::V), Some(egui::Key::V));
        assert_eq!(map_keysym_to_egui_key(Keysym::XF86_Paste), Some(egui::Key::Paste));
        assert_eq!(map_keysym_to_egui_key(Keysym::_5), Some(egui::Key::Num5));
    }

    #[test]
    fn desired_keyboard_interactivity_tracks_text_input_state() {
        assert_eq!(
            desired_keyboard_interactivity(false),
            KeyboardInteractivity::None
        );
        assert_eq!(
            desired_keyboard_interactivity(true),
            KeyboardInteractivity::OnDemand
        );
    }
