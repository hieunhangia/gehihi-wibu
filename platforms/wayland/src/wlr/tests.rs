    use super::*;
    use platform_ports::KeyCode;

    const ALL_KEY_CODES: &[KeyCode] = &[
        KeyCode::Ctrl,
        KeyCode::Shift,
        KeyCode::Alt,
        KeyCode::Super,
        KeyCode::A,
        KeyCode::B,
        KeyCode::C,
        KeyCode::D,
        KeyCode::E,
        KeyCode::F,
        KeyCode::G,
        KeyCode::H,
        KeyCode::I,
        KeyCode::J,
        KeyCode::K,
        KeyCode::L,
        KeyCode::M,
        KeyCode::N,
        KeyCode::O,
        KeyCode::P,
        KeyCode::Q,
        KeyCode::R,
        KeyCode::S,
        KeyCode::T,
        KeyCode::U,
        KeyCode::V,
        KeyCode::W,
        KeyCode::X,
        KeyCode::Y,
        KeyCode::Z,
        KeyCode::Digit0,
        KeyCode::Digit1,
        KeyCode::Digit2,
        KeyCode::Digit3,
        KeyCode::Digit4,
        KeyCode::Digit5,
        KeyCode::Digit6,
        KeyCode::Digit7,
        KeyCode::Digit8,
        KeyCode::Digit9,
        KeyCode::F1,
        KeyCode::F2,
        KeyCode::F3,
        KeyCode::F4,
        KeyCode::F5,
        KeyCode::F6,
        KeyCode::F7,
        KeyCode::F8,
        KeyCode::F9,
        KeyCode::F10,
        KeyCode::F11,
        KeyCode::F12,
        KeyCode::Enter,
        KeyCode::Tab,
        KeyCode::Escape,
        KeyCode::Backspace,
        KeyCode::Delete,
        KeyCode::Insert,
        KeyCode::Space,
        KeyCode::Home,
        KeyCode::End,
        KeyCode::PageUp,
        KeyCode::PageDown,
        KeyCode::Up,
        KeyCode::Down,
        KeyCode::Left,
        KeyCode::Right,
        KeyCode::Minus,
        KeyCode::Equal,
        KeyCode::LeftBracket,
        KeyCode::RightBracket,
        KeyCode::Backslash,
        KeyCode::Semicolon,
        KeyCode::Apostrophe,
        KeyCode::Grave,
        KeyCode::Comma,
        KeyCode::Period,
        KeyCode::Slash,
        KeyCode::VolumeMute,
        KeyCode::VolumeDown,
        KeyCode::VolumeUp,
        KeyCode::MediaNext,
        KeyCode::MediaPrev,
        KeyCode::MediaStop,
        KeyCode::MediaPlayPause,
        KeyCode::PrintScreen,
        KeyCode::BrightnessDown,
        KeyCode::BrightnessUp,
    ];

    #[test]
    fn select_wayland_backend_matrix() {
        // GNOME / ubuntu:GNOME -> PortalEis even with virtual keyboard
        for de in ["GNOME", "ubuntu:GNOME", "KDE", "plasma:wayland"] {
            let support = WaylandProtocolSupport {
                has_virtual_keyboard: true,
                has_virtual_pointer: true,
                desktop_env: Some(de.to_string()),
                ..WaylandProtocolSupport::default()
            };
            assert_eq!(
                select_wayland_backend(&support, false),
                WaylandBackendKind::PortalEis,
                "desktop_env={de} include_control=false"
            );
            assert_eq!(
                select_wayland_backend(&support, true),
                WaylandBackendKind::PortalEis,
                "desktop_env={de} include_control=true"
            );
        }

        // Hyprland / Sway / Niri with both virtual keyboard and pointer -> Wlr
        for (hypr, sway, niri) in [(true, false, false), (false, true, false), (false, false, true)] {
            let support = WaylandProtocolSupport {
                has_virtual_keyboard: true,
                has_virtual_pointer: true,
                desktop_env: Some("GNOME".to_string()), // explicit wlr env overrides
                has_hyprland_env: hypr,
                has_sway_env: sway,
                has_niri_env: niri,
                ..WaylandProtocolSupport::default()
            };
            assert_eq!(select_wayland_backend(&support, false), WaylandBackendKind::Wlr);
            assert_eq!(select_wayland_backend(&support, true), WaylandBackendKind::Wlr);
        }

        // Hyprland with virtual keyboard only: typing -> Wlr, control -> PortalEis
        let vk_only = WaylandProtocolSupport {
            has_virtual_keyboard: true,
            has_virtual_pointer: false,
            has_hyprland_env: true,
            ..WaylandProtocolSupport::default()
        };
        assert_eq!(select_wayland_backend(&vk_only, false), WaylandBackendKind::Wlr);
        assert_eq!(select_wayland_backend(&vk_only, true), WaylandBackendKind::PortalEis);

        // Generic wlroots compositor (no desktop env) with vk + vp -> Wlr
        let generic_wlr = WaylandProtocolSupport {
            has_virtual_keyboard: true,
            has_virtual_pointer: true,
            ..WaylandProtocolSupport::default()
        };
        assert_eq!(select_wayland_backend(&generic_wlr, false), WaylandBackendKind::Wlr);
        assert_eq!(select_wayland_backend(&generic_wlr, true), WaylandBackendKind::Wlr);

        // Neither vk nor vp -> PortalEis
        let empty = WaylandProtocolSupport::default();
        assert_eq!(select_wayland_backend(&empty, false), WaylandBackendKind::PortalEis);
        assert_eq!(select_wayland_backend(&empty, true), WaylandBackendKind::PortalEis);
    }

    #[test]
    fn modifier_bit_for_evdev_maps_distinct_bits() {
        let ctrl = modifier_bit_for_evdev(29);
        let shift = modifier_bit_for_evdev(42);
        let alt = modifier_bit_for_evdev(56);
        let sup = modifier_bit_for_evdev(125);

        assert_ne!(ctrl, 0);
        assert_ne!(shift, 0);
        assert_ne!(alt, 0);
        assert_ne!(sup, 0);
        assert_eq!(ctrl | shift | alt | sup, (1 << 0) | (1 << 2) | (1 << 3) | (1 << 6));
        assert_eq!(modifier_bit_for_evdev(30), 0); // A
        assert_eq!(modifier_bit_for_evdev(28), 0); // Enter
    }

    #[test]
    fn build_minimal_xkb_keymap_covers_all_88_keycodes_and_modifiers() {
        assert_eq!(ALL_KEY_CODES.len(), 88);
        let keymap = build_minimal_xkb_keymap();
        assert!(!keymap.contains('\0'));

        for &kc in ALL_KEY_CODES {
            let xkb_code = key_code_to_evdev(kc) + 8;
            let needle = format!("= {xkb_code};");
            assert!(
                keymap.contains(&needle),
                "keymap missing XKB keycode {xkb_code} for {kc:?}"
            );
        }

        assert!(keymap.contains("modifier_map Shift   { <LFSH> };"));
        assert!(keymap.contains("modifier_map Control { <LCTL> };"));
        assert!(keymap.contains("modifier_map Mod1    { <LALT> };"));
        assert!(keymap.contains("modifier_map Mod4    { <LWIN> };"));
    }

    #[test]
    fn select_wlr_output_priority_and_fallbacks() {
        let outputs = vec![
            WlrOutputMeta {
                name: Some("DP-1".to_string()),
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
            WlrOutputMeta {
                name: Some("DP-2".to_string()),
                x: 1920,
                y: 0,
                width: 1920,
                height: 1080,
            },
            WlrOutputMeta {
                name: Some("HDMI-A-1".to_string()),
                x: 0,
                y: 1080,
                width: 2560,
                height: 1440,
            },
        ];

        // 1. Exact mapping_id match wins even with identical resolutions
        let by_mid = PortalStreamInfo {
            node_id: 1,
            logical_size: Some((1920, 1080)),
            position: Some((0, 0)),
            mapping_id: Some("DP-2".to_string()),
        };
        assert_eq!(select_wlr_output(&outputs, &by_mid), Some(1));

        // 2. Exact (position, logical_size) match when mapping_id is absent
        let by_pos_size = PortalStreamInfo {
            node_id: 2,
            logical_size: Some((1920, 1080)),
            position: Some((1920, 0)),
            mapping_id: None,
        };
        assert_eq!(select_wlr_output(&outputs, &by_pos_size), Some(1));

        // 3. Position-only match when logical_size does not match
        let by_pos = PortalStreamInfo {
            node_id: 3,
            logical_size: Some((1280, 720)),
            position: Some((1920, 0)),
            mapping_id: None,
        };
        assert_eq!(select_wlr_output(&outputs, &by_pos), Some(1));

        // 4. Size-only match when position is absent
        let by_size = PortalStreamInfo {
            node_id: 4,
            logical_size: Some((2560, 1440)),
            position: None,
            mapping_id: None,
        };
        assert_eq!(select_wlr_output(&outputs, &by_size), Some(2));

        // 5. Fallback to index 0 when nothing matches
        let fallback = PortalStreamInfo {
            node_id: 5,
            logical_size: Some((800, 600)),
            position: Some((9999, 9999)),
            mapping_id: Some("UNKNOWN".to_string()),
        };
        assert_eq!(select_wlr_output(&outputs, &fallback), Some(0));

        // 6. Empty outputs slice -> None
        assert_eq!(select_wlr_output(&[], &fallback), None);
    }

    #[test]
    fn normalized_to_wlr_extent_scales_and_validates() {
        let origin = NormalizedPoint { x: 0.0, y: 0.0 };
        let end = NormalizedPoint { x: 1.0, y: 1.0 };
        let mid = NormalizedPoint { x: 0.5, y: 0.5 };

        assert_eq!(normalized_to_wlr_extent(origin, WLR_POINTER_EXTENT).unwrap(), (0, 0));
        assert_eq!(
            normalized_to_wlr_extent(end, WLR_POINTER_EXTENT).unwrap(),
            (65_535, 65_535)
        );
        assert_eq!(
            normalized_to_wlr_extent(mid, WLR_POINTER_EXTENT).unwrap(),
            (32_768, 32_768)
        );
        assert!(normalized_to_wlr_extent(mid, 0).is_err());
    }

    #[test]
    fn scroll_to_wlr_axis_maps_all_directions() {
        assert_eq!(scroll_to_wlr_axis(ScrollDirection::Up, 3), (false, -3, -45.0));
        assert_eq!(scroll_to_wlr_axis(ScrollDirection::Down, 2), (false, 2, 30.0));
        assert_eq!(scroll_to_wlr_axis(ScrollDirection::Left, 4), (true, -4, -60.0));
        assert_eq!(scroll_to_wlr_axis(ScrollDirection::Right, 1), (true, 1, 15.0));
    }

    #[test]
    fn take_matching_entry_only_invalidates_matching_receiver() {
        let first = Arc::new(1u32);
        let second = Arc::new(2u32);
        let mut slot: Option<Arc<u32>> = Some(Arc::clone(&first));

        // Non-matching receiver leaves the cached entry intact.
        assert!(take_matching_entry(&mut slot, |e| e, &second).is_none());
        assert!(slot.as_ref().is_some_and(|e| Arc::ptr_eq(e, &first)));

        // Matching receiver takes and clears the cached entry.
        let taken = take_matching_entry(&mut slot, |e| e, &first);
        assert!(taken.is_some_and(|e| Arc::ptr_eq(&e, &first)));
        assert!(slot.is_none());

        // Calling again on an empty slot is a clean no-op.
        assert!(take_matching_entry(&mut slot, |e| e, &first).is_none());
    }

    #[test]
    fn create_keymap_memfd_roundtrips_bytes_and_nul() {
        use std::io::Read;

        let mut payload = build_minimal_xkb_keymap().into_bytes();
        payload.push(0);

        let fd = create_keymap_memfd(&payload).expect("memfd creation should succeed");
        let mut file = std::fs::File::from(fd);
        let mut read_back = Vec::new();
        file.read_to_end(&mut read_back)
            .expect("memfd should be readable from offset 0");

        assert_eq!(read_back, payload);
        assert_eq!(read_back.last(), Some(&0));
    }

    #[tokio::test]
    async fn capture_snapshot_validation_and_dead_session_do_not_create_nested_runtime() {
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        let session = WaylandWlrSession {
            cmd_tx,
            alive: Arc::new(AtomicBool::new(false)),
            worker: Mutex::new(None),
        };

        assert!(session.capture_snapshot(0, 80).is_err());
        assert!(session.capture_snapshot(1280, 80).is_err());
        // Dropping a dead session inside an active Tokio runtime must not panic.
        drop(session);
    }
