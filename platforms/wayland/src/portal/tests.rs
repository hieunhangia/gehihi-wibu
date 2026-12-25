    use super::*;
    use std::io::Cursor;

    #[test]
    fn is_wayland_env_detects_wayland_and_rejects_x11() {
        assert!(is_wayland_env(Some("wayland"), None));
        assert!(is_wayland_env(Some(" Wayland "), None));
        assert!(is_wayland_env(Some("WAYLAND"), None));
        assert!(is_wayland_env(None, Some("wayland-0")));
        assert!(is_wayland_env(Some("x11"), Some("wayland-0")));

        assert!(!is_wayland_env(Some("x11"), None));
        assert!(!is_wayland_env(Some("x11"), Some("   ")));
        assert!(!is_wayland_env(None, None));
        assert!(!is_wayland_env(Some(""), Some("")));
    }

    #[test]
    fn encode_clipboard_bytes_handles_utf8_and_latin1_string() {
        assert_eq!(
            encode_clipboard_bytes("STRING", "café 😊"),
            vec![b'c', b'a', b'f', 0xE9, b' ', b'?']
        );
        let vn = "Xin chào Việt Nam! 😊";
        assert_eq!(
            encode_clipboard_bytes("text/plain;charset=utf-8", vn),
            vn.as_bytes()
        );
        assert_eq!(encode_clipboard_bytes("UTF8_STRING", vn), vn.as_bytes());
        assert_eq!(encode_clipboard_bytes("text/plain", vn), vn.as_bytes());
    }

    #[test]
    fn is_portal_cancelled_error_detects_ashpd_cancelled() {
        let cancelled = anyhow::Error::new(ashpd::Error::Response(ResponseError::Cancelled))
            .context("RemoteDesktop.Start response failed");
        assert!(is_portal_cancelled_error(&cancelled));

        let other_resp = anyhow::Error::new(ashpd::Error::Response(ResponseError::Other));
        assert!(!is_portal_cancelled_error(&other_resp));

        let generic = anyhow!("some unrelated portal error");
        assert!(!is_portal_cancelled_error(&generic));
    }

    #[test]
    fn select_preferred_text_mime_prefers_utf8_over_string() {
        let available = vec![
            "image/png".to_string(),
            "STRING".to_string(),
            "text/plain;charset=utf-8".to_string(),
        ];
        assert_eq!(
            select_preferred_text_mime(&available),
            Some("text/plain;charset=utf-8")
        );

        let fallback = vec!["text/plain;charset=iso-8859-1".to_string()];
        assert_eq!(
            select_preferred_text_mime(&fallback),
            Some("text/plain;charset=iso-8859-1")
        );

        assert_eq!(select_preferred_text_mime(&[]), None);
        assert_eq!(
            select_preferred_text_mime(&["image/png".to_string(), "application/pdf".to_string()]),
            None
        );
    }

    #[test]
    fn decode_clipboard_bytes_handles_latin1_and_utf8() {
        // Latin-1 0xE9 ('é') under STRING
        assert_eq!(decode_clipboard_bytes("STRING", &[0x63, 0x61, 0x66, 0xE9]), "café");

        // Vietnamese UTF-8
        let vn = "Xin chào Việt Nam!";
        assert_eq!(
            decode_clipboard_bytes("text/plain;charset=utf-8", vn.as_bytes()),
            vn
        );

        // Invalid UTF-8 replacement
        let lossy = decode_clipboard_bytes("UTF8_STRING", &[0x61, 0xFF, 0x62]);
        assert!(lossy.starts_with('a'));
        assert!(lossy.ends_with('b'));
        assert!(lossy.contains('\u{FFFD}'));
    }

    struct ZeroWriter;
    impl Write for ZeroWriter {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Ok(0)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn read_bounded_bytes_and_write_all_bytes_handle_limits_and_errors() {
        assert_eq!(read_bounded_bytes(Cursor::new(b""), 10).unwrap(), b"");
        assert_eq!(read_bounded_bytes(Cursor::new(b"abc"), 3).unwrap(), b"abc");
        assert!(read_bounded_bytes(Cursor::new(b"abcd"), 3).is_err());

        let mut sink = Vec::new();
        write_all_bytes(&mut sink, b"hello").unwrap();
        assert_eq!(sink, b"hello");

        assert!(write_all_bytes(ZeroWriter, b"hello").is_err());
    }

    #[test]
    fn resolve_clipboard_read_candidates_handles_known_non_text_text_and_empty() {
        // Non-empty non-text MIME list -> None (do not fall back to probing)
        assert_eq!(
            resolve_clipboard_read_candidates(&["image/png".to_string()]),
            None
        );

        // Non-empty list with text MIME -> (true, [preferred])
        assert_eq!(
            resolve_clipboard_read_candidates(&[
                "STRING".to_string(),
                "text/plain;charset=utf-8".to_string(),
            ]),
            Some((true, vec!["text/plain;charset=utf-8".to_string()]))
        );

        // Empty list -> (false, ADVERTISED_TEXT_MIMES)
        let expected_fallback: Vec<String> =
            ADVERTISED_TEXT_MIMES.iter().map(|&m| m.to_string()).collect();
        assert_eq!(
            resolve_clipboard_read_candidates(&[]),
            Some((false, expected_fallback))
        );
    }

    #[tokio::test]
    async fn owned_fd_pipe_round_trip_and_timeout() {
        let (rx, tx) = std::io::pipe().unwrap();
        let read_fd: OwnedFd = rx.into();
        let write_fd: OwnedFd = tx.into();
        let payload = b"Xin chao pipe!".to_vec();

        let writer = write_owned_fd_with_timeout(write_fd, payload.clone(), Duration::from_secs(2));
        let reader = read_owned_fd_with_timeout(read_fd, Duration::from_secs(2), 1024);

        let (write_res, read_res) = tokio::join!(writer, reader);
        write_res.unwrap();
        assert_eq!(read_res.unwrap(), payload);

        // Timeout when write end remains open and sends nothing
        let (rx2, _tx2) = std::io::pipe().unwrap();
        let read_fd2: OwnedFd = rx2.into();
        let err = read_owned_fd_with_timeout(read_fd2, Duration::from_millis(30), 1024)
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("timed out"));
    }

    #[test]
    fn lazy_wayland_control_validates_args_before_portal() {
        let ctrl = LazyWaylandControl::new();
        assert!(ctrl.type_text("bad\ntext", PasteShortcut::CtrlV).is_err());
        assert!(ctrl.type_text("", PasteShortcut::CtrlV).is_err());
        assert!(ctrl.scroll(None, ScrollDirection::Down, 0).is_err());
        assert!(ctrl.scroll(None, ScrollDirection::Up, 21).is_err());
        assert!(ctrl.capture_snapshot(0, 85).is_err());
    }
