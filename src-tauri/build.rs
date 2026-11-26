fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "get_settings",
            "save_settings",
            "export_settings",
            "import_settings",
            "set_provider_key",
            "clear_provider_key",
            "has_provider_key",
            "get_session_state",
            "start_typed_session",
            "start_voice_session",
            "finish_voice_session",
            "cancel_session",
            "advance_session",
            "back_session",
            "repeat_session",
            "retry_session",
            "set_paused",
            "clear_history",
            "test_microphone",
            "test_provider",
            "play_voice_sample",
        ]),
    ))
    .expect("failed to build Awaaz Cursor");
}
