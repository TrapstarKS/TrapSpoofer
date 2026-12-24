pub mod api_dump;
mod atomic_file;
pub mod commands;
pub mod domain;
pub mod error;
pub mod mcp;
pub mod studio_bridge;
pub mod utils;

use tauri::Manager;

macro_rules! specta_commands {
    () => {
        tauri_specta::collect_commands![
            crate::commands::anim_parser::parse_animation_data,
            crate::commands::assets::fetch_assets,
            crate::commands::assets::fetch_roblox_thumbnail,
            crate::commands::assets::fetch_animation_xml,
            crate::commands::auth::get_cookie_from_roblox_studio,
            crate::commands::auth::studio_accounts::detect_studio_accounts,
            crate::commands::auth::get_cookie_from_auto_detect,
            crate::commands::auth::delete_saved_roblox_profile_cookie,
            crate::commands::auth::get_csrf_token,
            crate::commands::auth::get_authenticated_user_id,
            crate::commands::auth::get_roblox_user_info,
            crate::commands::auth::get_roblox_user_avatar,
            crate::commands::auth::get_manageable_groups,
            crate::commands::auth::get_group_icon,
            crate::commands::auth::get_group_icons_batch,
            crate::commands::auth::detect_opencloud_api_key_owner,
            crate::commands::auth::validate_opencloud_api_key,
            crate::commands::auth::get_auth_metadata,
            crate::commands::startup::close_splashscreen,
            crate::commands::startup::sync_roblox_plugin,
            crate::commands::startup::keep_window_on_relaunch,
            crate::commands::startup::set_autostart,
            crate::commands::fs::clear_app_cache,
            crate::commands::fs::play_roblox_audio,
            crate::commands::fs::show_notification,
            crate::commands::ipc::app::window_minimize,
            crate::commands::ipc::app::window_close,
            crate::commands::ipc::app::quit_app,
            crate::commands::ipc::app::get_app_version,
            crate::commands::ipc::app::get_release_source,
            crate::commands::ipc::app::get_runtime_info,
            crate::commands::ipc::app::open_external,
            crate::commands::ipc::app::select_folder,
            crate::commands::ipc::app::reveal_in_folder,
            crate::commands::ipc::app::uninstall_app,
            crate::commands::ipc::app::clear_plugin_cache,
            crate::commands::ipc::app::open_frontend_devtools,
            crate::commands::ipc::app::set_proxy_url,
            crate::commands::ipc::job::run_spoofer_action,
            crate::commands::ipc::job::publish::inspect_publish_files,
            crate::commands::ipc::job::publish::list_publish_folder,
            crate::commands::ipc::job::publish::set_publish_rate_limit,
            crate::commands::spoofer::permissions::get_asset_permissions,
            crate::commands::ipc::job::spoofer_pause,
            crate::commands::ipc::job::spoofer_resume,
            crate::commands::ipc::job::spoofer_cancel,
            crate::commands::ipc::job::force_reset_spoofer_job,
            crate::commands::ipc::job::spoofer_job_status,
            crate::commands::ipc::logging::append_debug_log,
            crate::commands::ipc::logging::open_logs_folder,
            crate::commands::ipc::logging::open_plugins_folder,
            crate::commands::ipc::logging::copy_debug_info,
            crate::commands::ipc::logging::export_support_report,
            crate::commands::ipc::profile::get_roblox_profile,
            crate::commands::ipc::profile::fetch_audio_quota,
            crate::commands::ipc::secrets::load_profile_secrets,
            crate::commands::ipc::secrets::save_profile_secrets,
            crate::commands::ipc::secrets::clear_profile_secrets,
            crate::commands::jobs::get_jobs,
            crate::commands::jobs::delete_job,
            crate::commands::jobs::open_job_log,
            crate::commands::resolver::resolve_asset_creators,
            crate::commands::resolver::resolve_script_references,
            crate::commands::resolver::validate_asset_ids,
            crate::commands::roblox_status::check_roblox_api_status,
            crate::commands::place_parser::parse_place_file,
            crate::commands::spoofer::memory::find_studio_process,
            crate::commands::spoofer::memory::focus_and_save_studio,
            crate::commands::spoofer::memory::scan_and_replace_multiple_strings,
            crate::commands::spoofer::clear_asset_cache,
            crate::commands::spoofer::remote_cache::initialize_remote_cache,
            crate::commands::spoofer::permissions::patch_asset_permissions,
            crate::commands::spoofer::permissions::batch_grant_asset_permissions,
            crate::commands::spoofer::permissions::set_asset_privacy,
            crate::commands::spoofer::permissions::set_permission_rate_limit,
            crate::studio_bridge::cancel_studio_operation,
            crate::studio_bridge::preview_studio_replacements,
            crate::commands::spoofer::place::get_place_id_from_creator,
            crate::commands::spoofer::place::get_multiple_place_ids,
            crate::commands::spoofer::place::discover_asset_place_id,
            crate::commands::spoofer::place::get_universe_id_from_place_id,
            crate::commands::spoofer::place::search_global_places,
            crate::commands::spoofer::place::clear_downloads_directory_command,
            crate::commands::spoofer::place::find_asset_by_name,
            crate::commands::studio::push_to_studio,
            crate::commands::studio::apply_mesh_to_studio,
            crate::commands::asset_queries::check_asset_access,
            crate::commands::asset_queries::recheck_asset_moderation,
            crate::commands::studio::set_plugin_batch_size,
            crate::studio_bridge::set_bridge_skip_owned_check,
            crate::studio_bridge::get_plugin_bridge_port,
            crate::studio_bridge::get_studio_health_status,
            crate::studio_bridge::get_port_diagnostic,
            crate::studio_bridge::get_studio_asset_snapshots,
            crate::commands::studio::get_studio_local_references,
            crate::studio_bridge::scene_export::begin_scene_export,
            crate::studio_bridge::scene_export::read_scene_export,
            crate::studio_bridge::scene_export::cancel_scene_export,
            crate::commands::scene_bundle::begin_scene_bundle,
            crate::commands::scene_bundle::append_scene_bundle,
            crate::commands::scene_bundle::finish_scene_bundle,
            crate::commands::place_file::scan_place_file_assets,
            crate::commands::place_file::write_spoofed_place_file,
            crate::mcp::mcp_respond,
            crate::mcp::mcp_progress,
            crate::mcp::mcp_set_frontend_ready,
            crate::mcp::mcp_set_enabled,
            crate::mcp::mcp_get_info
        ]
    };
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(debug_assertions)]
    {
        log::info!("TrapSpoofer: Exporting Specta bindings in a high-stack thread...");
        std::thread::Builder::new()
            .stack_size(128 * 1024 * 1024)
            .name("specta-export".to_string())
            .spawn(|| {
                let builder =
                    tauri_specta::Builder::<tauri::Wry>::new().commands(specta_commands!());
                builder
                    .export(specta_typescript::Typescript::default(), "../src/types/bindings.ts")
                    .expect("Failed to export typescript bindings");
            })
            .expect("Failed to spawn specta thread")
            .join()
            .expect("Failed to join specta thread");
        log::info!("TrapSpoofer: Finished Exporting Specta bindings!");
    }

    std::panic::set_hook(Box::new(|info| {
        let msg =
            format!("TrapSpoofer encountered a fatal error. Please check the logs.\n\n{}", info);
        log::error!("FATAL PANIC: {}", msg);
        let _ = rfd::MessageDialog::new()
            .set_title("Fatal Error")
            .set_description(&msg)
            .set_level(rfd::MessageLevel::Error)
            .show();
    }));

    log::info!("TrapSpoofer: Initializing Tauri Builder...");
    let builder = tauri_specta::Builder::<tauri::Wry>::new().commands(specta_commands!());

    #[allow(unused_mut)]
    let mut app_builder = tauri::Builder::default()
        // First, so a second launch only brings the running window back instead of
        // starting another copy that fights over the bridge and MCP ports.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            crate::commands::startup::show_main_window(app);
        }))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec![crate::commands::startup::AUTOSTART_ARG]),
        ))
        .plugin(tauri_plugin_process::init())
        .invoke_handler(builder.invoke_handler())
        .plugin(tauri_plugin_os::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_http::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_updater::Builder::new().build());

    #[cfg(debug_assertions)]
    {
        app_builder = app_builder.plugin(tauri_plugin_playwright::init());
    }

    app_builder
        .setup(|app| {
            #[cfg(any(windows, target_os = "linux"))]
            {
                use tauri_plugin_deep_link::DeepLinkExt;
                let _ = app.deep_link().register_all();
            }

            app.handle().plugin(
                tauri_plugin_log::Builder::default().level(log::LevelFilter::Info).build(),
            )?;

            if let Ok(data_dir) = app.path().app_data_dir() {
                if let Err(error) =
                    crate::domain::asset_owners::initialize(&data_dir.join("metadata-cache"))
                {
                    log::warn!("Could not initialize asset owner cache: {error}");
                }
            }
            crate::commands::startup::begin_startup(app.handle());
            tauri::async_runtime::spawn(crate::studio_bridge::start_server(app.handle().clone()));
            tauri::async_runtime::spawn(crate::mcp::start_server(app.handle().clone()));

            use tauri::menu::{Menu, MenuItem};
            use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
            let portuguese = tauri_plugin_os::locale().is_some_and(|l| l.starts_with("pt"));
            let (open_label, quit_label) =
                if portuguese { ("Abrir", "Sair") } else { ("Open", "Quit") };
            let open = MenuItem::with_id(app, "open", open_label, true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", quit_label, true, None::<&str>)?;
            let tray_menu = Menu::with_items(app, &[&open, &quit])?;
            let _tray = TrayIconBuilder::new()
                .icon(
                    app.default_window_icon()
                        .cloned()
                        .expect("default window icon should be bundled for tray setup"),
                )
                .tooltip("TrapSpoofer")
                .menu(&tray_menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "open" => crate::commands::startup::show_main_window(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        crate::commands::startup::show_main_window(tray.app_handle());
                    }
                })
                .build(app)?;

            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while running tauri application")
        .run(|_app, _event| {
            // Dock or Finder click while the window is hidden.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = _event {
                crate::commands::startup::show_main_window(_app);
            }
        });
    log::info!("TrapSpoofer: Exiting run()");
}
