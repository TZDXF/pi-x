mod app_update;
mod atomic_write;
mod aux_leases;
#[cfg(test)]
mod aux_lifecycle_scenarios;
mod aux_reap;
mod builtin_extensions;
mod commands;
mod csv_preview;
mod data_dir;
mod desktop;
mod editor;
mod editor_icon;
mod errors;
mod file_preview;
mod fs_search;
mod fs_walk;
mod logs;
mod mcp;
mod notifications;
mod packages;
mod pi_data;
mod pi_locate;
mod pi_update;
mod paths;
mod platform;
mod preview_guard;
mod preview_proxy;
mod project_watch;
mod process;
#[cfg(feature = "remote-access")]
mod remote;
#[cfg(not(feature = "remote-access"))]
#[path = "remote_disabled.rs"]
mod remote;
mod rpc;
mod schedules;
mod secrets;
mod session_file_rewind;
mod session_search;
mod session_watch;
mod sessions;
mod skills;
mod ssh;
mod ssh_sessions;
mod storage;
mod terminal;
mod terminal_open;
mod title_generation;
mod trust;
mod usage;
mod workspace_git;

use rpc::RpcState;
use tauri::Manager;
use tauri_plugin_opener::OpenerExt;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    if ssh::transport::answer_askpass() {
        return;
    }
    // The login-shell PATH probe (see pi_locate) can take up to its timeout;
    // warm it off the main thread so the first pi resolution never stalls here.
    std::thread::spawn(pi_locate::prime_login_shell_path);
    tauri::Builder::default()
        // Keep this first so duplicate launches exit before other plugins or services start.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            desktop::restore(app);
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(RpcState::default())
        .manage(schedules::ScheduleState::default())
        .manage(terminal::TerminalState::default())
        .setup(|app| {
            data_dir::initialize()?;
            logs::initialize();
            // 一次性迁移：为侧栏历史里缺 sidecar 的会话补写纳管标记，
            // 避免列表改为仅展示 PiX 会话后既有历史消失。
            sessions::adopt_known_sessions(commands::workspace_state::known_session_files());
            schedules::start(app.handle().clone())?;
            // 辅助对话的孤儿回收（§5）：纯兜底，正常路径是关闭即 rpc_kill。
            aux_reap::start(app.handle().clone())?;
            session_watch::start(app.handle().clone());
            let config = app.config().app.windows[0].clone();
            let handle = app.handle().clone();
            tauri::WebviewWindowBuilder::from_config(app, &config)?
                .data_directory(data_dir::root().join("webview"))
                // 界面缩放全部由前端快捷键驱动（TZD-168）：关掉 WRY 自带的缩放热键，
                // 避免它和前端处理器叠乘。Windows WebView2 的 IsZoomControlEnabled 与
                // 捏合缩放也由这个开关控制（见 wry 的 set_webview_settings）。
                .zoom_hotkeys_enabled(false)
                // window.open() and target=_blank links open in the system
                // browser instead of being blocked by the webview.
                .on_new_window(move |url, _features| {
                    let _ = handle.opener().open_url(url.to_string(), None::<&str>);
                    tauri::webview::NewWindowResponse::Deny
                })
                .build()?;
            desktop::setup(app.handle())?;
            #[cfg(feature = "remote-access")]
            {
                app.manage(remote::RemoteState::default());
                let handle = app.handle().clone();
                let cfg = remote::load(&handle);
                if cfg.enabled {
                    tauri::async_runtime::spawn(async move {
                        if let Err(e) = remote::remote_set(handle, true, cfg.port).await {
                            eprintln!("Remote server: {e}");
                        }
                    });
                }
            }
            #[cfg(not(feature = "remote-access"))]
            let _ = app;
            Ok(())
        })
        .on_window_event(desktop::on_window_event)
        .invoke_handler(tauri::generate_handler![
            schedules::schedule_list,
            schedules::schedule_save,
            schedules::schedule_delete,
            schedules::schedule_run,
            remote::remote_status,
            remote::remote_set,
            remote::remote_password_set,
            notifications::send_notification,
            commands::pi::pi_detect,
            pi_update::pi_update_check,
            pi_update::pi_update_execute,
            app_update::app_update_check,
            app_update::app_update_install,
            app_update::app_update_restart,
            commands::pi::pi_settings_get,
            commands::pi::pi_settings_save,
            commands::workspace_state::workspace_state_get,
            commands::workspace_state::workspace_state_update,
            commands::config::app_config_get,
            commands::config::app_config_save,
            commands::config::app_preference_set,
            commands::config::projectless_dir_resolve,
            commands::prompts::global_prompt_list,
            commands::prompts::global_prompt_save,
            commands::pi::trust_status,
            commands::pi::trust_save,
            commands::pi::rpc_spawn,
            commands::pi_aux::aux_spawn,
            commands::aux_leases::aux_claim,
            commands::aux_leases::aux_release,
            commands::aux_leases::aux_list,
            commands::pi::rpc_request,
            commands::pi::rpc_notify,
            commands::pi::rpc_kill,
            commands::pi::pix_log,
            commands::pi::rpc_running,
            commands::pi::rpc_sessions,
            commands::ssh::ssh_connection_list,
            commands::ssh::ssh_connection_save,
            commands::ssh::ssh_connection_delete,
            commands::ssh::ssh_connection_probe,
            commands::ssh::ssh_probe_target,
            commands::ssh::ssh_deploy_status,
            commands::ssh::ssh_deploy_pi,
            commands::ssh::ssh_trust_status,
            commands::ssh::ssh_trust_save,
            commands::ssh::wsl_distro_list,
            commands::ssh::docker_container_list,
            ssh_sessions::ssh_sessions,
            ssh_sessions::ssh_session_search,
            commands::files::session_list,
            session_search::session_search,
            usage::usage_summary,
            storage::storage_summary,
            storage::storage_cleanup,
            commands::files::session_list_unarchived,
            sessions::session_mtime,
            sessions::session_history,
            sessions::session_last_error,
            sessions::session_update,
            sessions::session_delete,
            sessions::session_duplicate,
            sessions::session_adopt,
            sessions::session_list_archived,
            title_generation::session_generate_title,
            workspace_git::workspace_git_info,
            workspace_git::workspace_git_create,
            workspace_git::workspace_git_prepare,
            session_file_rewind::session_file_rewind_preview,
            session_file_rewind::session_file_rewind_apply,
            session_file_rewind::session_file_rewind_state_get,
            commands::files::search_files,
            commands::files::list_project_directory,
            commands::files::read_file_preview,
            commands::files::read_csv_page,
            project_watch::watch_project_files,
            project_watch::unwatch_project_files,
            project_watch::set_project_files_interest,
            commands::files::session_export_file,
            commands::files::open_path,
            editor::open_in_editor,
            editor::open_project_in_editor,
            editor::detect_editors,
            terminal_open::open_terminal_in_dir,
            editor_icon::editor_icons,
            commands::models::models_config_get,
            commands::models::models_config_save,
            commands::models::models_fetch,
            commands::pi::app_version_get,
            mcp::mcp_config_read,
            mcp::mcp_config_save,
            mcp::mcp_status,
            mcp::mcp_check,
            packages::package_catalog,
            packages::package_list,
            packages::package_install,
            packages::package_remove,
            packages::package_update,
            packages::package_list_files,
            packages::package_read_file,
            packages::package_resources,
            packages::package_set_resource,
            packages::package_translate,
            skills::skills_hosted_list,
            skills::skills_discovered_list,
            skills::skills_hosted_open_dir,
            skills::skills_hosted_delete,
            skills::skills_hosted_set_enabled,
            skills::skills_list_files,
            skills::skills_read_file,
            terminal::term_create,
            terminal::term_write,
            terminal::term_resize,
            terminal::term_kill,
            preview_proxy::preview_proxy_info,
            desktop::set_tray_labels,
            desktop::devtools_toggle,
            desktop::set_webview_zoom,
            platform::window_platform,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                logs::write("app", "RunEvent::Exit: killing all pi processes");
                let state = app.state::<RpcState>();
                let _ = tauri::async_runtime::block_on(rpc::kill_all(&state));
                terminal::kill_all(&app.state::<terminal::TerminalState>());
            }
        });
}
