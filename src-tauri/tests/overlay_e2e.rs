use std::time::{Duration, Instant};

use tempfile::tempdir;

use kotobalive_lib::asr::{AsrOutputEvent, AsrStage};
use kotobalive_lib::config::{ConfigStore, SubtitleDisplayMode, ThemeMode};
use kotobalive_lib::db::Database;
use kotobalive_lib::nlp::{build_subtitle_event, UtteranceStage};
use kotobalive_lib::overlay::hit_test::{
    clamp_bounds_to_monitors, default_bounds_for_monitor, point_in_logical_rects,
    HoverStateMachine, LogicalRect, MonitorRect, OverlayBounds, LEAVE_DEBOUNCE,
};
use kotobalive_lib::overlay::platform;
use kotobalive_lib::overlay::OverlayManager;

#[test]
fn e2e_asr_to_lindera_subtitle_event_pipeline() {
    let partial = AsrOutputEvent {
        utterance_id: "live-utt-001".to_string(),
        stage: AsrStage::Partial,
        text_ja: "次の曲はみんなで".to_string(),
        timestamp_ms: 1_700_000_000_000,
        duration_ms: 850,
        has_audio_clip: false,
    };
    let ev_partial = build_subtitle_event("live-session-1".to_string(), &partial);
    assert_eq!(ev_partial.stage, UtteranceStage::Partial);
    assert_eq!(ev_partial.text_ja, partial.text_ja);
    assert!(!ev_partial.tokens.is_empty());

    let final_out = AsrOutputEvent {
        utterance_id: "live-utt-001".to_string(),
        stage: AsrStage::Final,
        text_ja: "次の曲はみんなでペンライト振って盛り上がってね！".to_string(),
        timestamp_ms: 1_700_000_000_000,
        duration_ms: 2_300,
        has_audio_clip: true,
    };
    let ev_final = build_subtitle_event("live-session-1".to_string(), &final_out);
    assert_eq!(ev_final.utterance_id, ev_partial.utterance_id);
    assert_eq!(ev_final.stage, UtteranceStage::Final);
    assert!(ev_final.has_audio_clip);
    assert!(ev_final.translation.is_none());
    assert!(!ev_final.translation_streaming);

    // Concatenating all token surfaces must strictly reconstruct the original Japanese sentence.
    let reconstructed: String = ev_final.tokens.iter().map(|t| t.surface.as_str()).collect();
    assert_eq!(reconstructed, final_out.text_ja);
    assert!(ev_final
        .tokens
        .iter()
        .any(|t| t.lookup_able && t.ruby.iter().any(|seg| seg.reading.is_some())));
}

#[test]
fn e2e_high_dpi_hit_testing_and_hover_lifecycle() {
    // Calling Win32 GetCursorPos must never panic (may return None on locked/non-interactive CI desktops).
    let _ = platform::cursor_position_physical();

    // Simulate a 4K 175% primary display (3840x2160 @ 1.75x) + 125% secondary monitor on the left.
    let primary = MonitorRect {
        x: 0,
        y: 0,
        width: 3840,
        height: 2160,
        scale_factor: 1.75,
    };
    let left_secondary = MonitorRect {
        x: -1920,
        y: 200,
        width: 1920,
        height: 1080,
        scale_factor: 1.25,
    };

    let init_bounds = default_bounds_for_monitor(&primary);
    assert_eq!(init_bounds.scale_factor, 1.75);

    let subtitle_card = LogicalRect {
        x: 12.0,
        y: 72.0,
        width: 796.0,
        height: 136.0,
    };
    let hover_toolbar = LogicalRect {
        x: 12.0,
        y: 34.0,
        width: 420.0,
        height: 38.0,
    };

    let mut sm = HoverStateMachine::new(LEAVE_DEBOUNCE);
    let t0 = Instant::now();

    // 1) Cursor in transparent padding above subtitle card -> stays click-through.
    let blank_phys = (
        init_bounds.x + (100.0 * 1.75_f64).round() as i32,
        init_bounds.y + (10.0 * 1.75_f64).round() as i32,
    );
    let hit_blank = point_in_logical_rects(
        blank_phys,
        (init_bounds.x, init_bounds.y),
        1.75,
        &[subtitle_card],
    );
    assert!(!hit_blank);
    assert_eq!(sm.update(hit_blank, false, t0), None);
    assert!(!sm.is_hovered());

    // 2) Cursor enters subtitle card -> immediately exits click-through.
    let card_phys = (
        init_bounds.x + (320.0 * 1.75_f64).round() as i32,
        init_bounds.y + (140.0 * 1.75_f64).round() as i32,
    );
    let hit_card = point_in_logical_rects(
        card_phys,
        (init_bounds.x, init_bounds.y),
        1.75,
        &[subtitle_card],
    );
    assert!(hit_card);
    assert_eq!(
        sm.update(hit_card, false, t0 + Duration::from_millis(33)),
        Some(true)
    );

    // 3) Toolbar fades in; moving cursor onto toolbar keeps hover active.
    let toolbar_phys = (
        init_bounds.x + (180.0 * 1.75_f64).round() as i32,
        init_bounds.y + (50.0 * 1.75_f64).round() as i32,
    );
    let hit_toolbar = point_in_logical_rects(
        toolbar_phys,
        (init_bounds.x, init_bounds.y),
        1.75,
        &[subtitle_card, hover_toolbar],
    );
    assert!(hit_toolbar);
    assert_eq!(
        sm.update(hit_toolbar, false, t0 + Duration::from_millis(66)),
        None
    );
    assert!(sm.is_hovered());

    // 4) Leaving to blank waits 120ms debounce then restores click-through.
    let leave_t = t0 + Duration::from_millis(100);
    assert_eq!(sm.update(false, false, leave_t), None);
    assert_eq!(
        sm.update(false, false, leave_t + Duration::from_millis(90)),
        None
    );
    assert_eq!(
        sm.update(false, false, leave_t + Duration::from_millis(125)),
        Some(false)
    );
    assert!(!sm.is_hovered());

    // 5) Multi-monitor mixed-DPI preservation and disconnected-display recovery.
    let on_left = OverlayBounds {
        x: -1600,
        y: 800,
        width: 760.0,
        height: 200.0,
        scale_factor: 1.25,
    };
    let kept = clamp_bounds_to_monitors(&on_left, &[primary, left_secondary], 0);
    assert_eq!(kept.x, -1600);
    assert_eq!(kept.scale_factor, 1.25);

    let recovered = clamp_bounds_to_monitors(&on_left, &[primary], 0);
    assert!(recovered.x >= 0 && recovered.x < primary.width as i32);
    assert_eq!(recovered.width, 760.0);
    assert_eq!(recovered.scale_factor, 1.75);
}

#[test]
fn e2e_overlay_settings_and_preset_config_roundtrip() {
    let dir = tempdir().expect("create tempdir");
    let cfg_store = std::sync::Arc::new(
        ConfigStore::load_or_init(dir.path().join("config.json")).expect("init config"),
    );
    let db = Database::open(&dir.path().join("app.db")).expect("open db");

    let mut cfg = cfg_store.get().expect("read config");
    cfg.theme = ThemeMode::Dark;
    cfg.appearance.accent_preset = "shiro".to_string();
    cfg.overlay.display_mode = SubtitleDisplayMode::OriginalOnly;
    cfg.overlay.font_size = 28;
    cfg.overlay.ruby_size = 14;
    cfg.overlay.opacity = 0.72;
    cfg.overlay.max_lines = 3;
    cfg.overlay.show_furigana = false;
    cfg.overlay.font_family = Some("Yu Gothic UI".to_string());
    cfg.overlay.original_color = Some("#FFF5F8".to_string());
    cfg.overlay.translation_color = Some("#D2DCF5".to_string());
    cfg.overlay.use_accent_highlight = false;
    cfg.overlay.click_through_locked = true;

    cfg_store.update(cfg.clone()).expect("persist config");

    // Verify OverlayManager picks up persisted lock state from ConfigStore on restart.
    let reloaded_cfg = std::sync::Arc::new(
        ConfigStore::load_or_init(dir.path().join("config.json")).expect("reload config"),
    );
    let manager = OverlayManager::new(db, reloaded_cfg.clone());
    let state = manager.get_state();
    assert!(state.locked);
    assert!(!state.visible);
    assert_eq!(reloaded_cfg.get().expect("get"), cfg);
}
