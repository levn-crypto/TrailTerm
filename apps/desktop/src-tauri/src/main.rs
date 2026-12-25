#![forbid(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent_quota;
mod agent_registry;
mod bench;
mod checkpoint_ops;
mod cli_models;
mod commands;
mod commit_ai;
mod context;
mod faults;
mod file_ops;
mod graph_s24_ops;
mod indexer;
mod linked_workspaces;
mod plugin_host;
mod pty_manager;
mod s103_smoke;
mod search_git_ops;
mod session;
mod session_inspector_ops;
mod agent_fork;
mod test_runner;
mod ui_state;
#[cfg(unix)]
mod unix_cli;
mod updater;
mod watcher;
mod workspace_ops;
mod worktree_smoke;

use commands::{
    HostState, build_app_info_dto, build_health_dto, get_app_info, get_real_subgraph, health_check,
    list_workspace_files, open_document, open_snapshot_document, resolve_byte_range, save_document,
};
use tauri::Manager;
use ae_core::snapshot::SnapshotStore;
use ae_domain::error::{DomainError, ErrorCode};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn locate_repo_root() -> PathBuf {
    if let Ok(manifest) = std::env::var("CARGO_MANIFEST_DIR") {
        let p = PathBuf::from(manifest);
        if let Some(root) = p.parent().and_then(|x| x.parent()).and_then(|x| x.parent())
            && root.join("tests/fixtures/python/minimal").exists()
        {
            return root.to_path_buf();
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut cur = exe.parent().map(Path::to_path_buf);
        while let Some(dir) = cur {
            if dir.join("tests/fixtures/python/minimal").exists() {
                return dir;
            }
            cur = dir.parent().map(Path::to_path_buf);
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &to)?;
        } else if ty.is_file() {
            fs::copy(entry.path(), &to)?;
        }
    }
    Ok(())
}

fn init_host_state() -> std::io::Result<HostState> {
    let repo = locate_repo_root();
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    let temp = std::env::temp_dir();
    // SQLite NOFOLLOW and pasted-image previews need a physical parent on macOS.
    #[cfg(unix)]
    let temp = temp.canonicalize()?;
    let session_dir = temp.join(format!("aeditor-desktop-{}-{nonce}", std::process::id()));
    fs::create_dir(&session_dir)?;
    let (scratch_root, workspace_id) = match std::env::var_os("AE_WORKSPACE_ROOT") {
        Some(custom) => {
            let p = PathBuf::from(custom);
            if !p.is_dir() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("AE_WORKSPACE_ROOT is not a directory: {}", p.display()),
                ));
            }
            let root = PathBuf::from(ae_core::worktree::display_path(&p.canonicalize()?));
            (root, "local-workspace".to_string())
        }
        None => {
            let scratch_root = session_dir.join("workspace");
            fs::create_dir(&scratch_root)?;
            let minimal_src = repo.join("tests/fixtures/python/minimal");
            if minimal_src.exists() {
                let _ = copy_dir_recursive(&minimal_src, &scratch_root);
            } else {
                let _ = fs::create_dir_all(&scratch_root);
            }
            let _ = fs::write(
                scratch_root.join("utf8_crlf_case.py"),
                b"# \xE4\xB8\xAD\xF0\x9F\x98\x80\r\ndef greeting():\r\n    return 1\r\n",
            );
            (scratch_root, "fixture-workspace".to_string())
        }
    };
    let snapshot_store = snapshot_store();
    let db_path = match std::env::var_os("AE_SNAPSHOT_DATABASE") {
        Some(val) => Some(PathBuf::from(val)),
        None if std::env::var_os("AE_SNAPSHOT_BRIDGE").is_none() => {
            Some(session_dir.join("state.sqlite"))
        }
        None => None,
    };
    let runs_dir = session_dir.join("test-runs");
    let audit_path = session_dir.join("audit.ndjson");
    let index = indexer::IndexSession::open(&workspace_id, db_path.clone(), &scratch_root, &snapshot_store);
    let watcher_runtime = std::sync::Arc::new(watcher::WatcherRuntime::open(
        scratch_root.clone(),
        index.skip_paths(),
    ));
    let session_hub = std::sync::Arc::new(std::sync::Mutex::new(session::SessionHub::new(
        session::WorkspaceEntry {
            workspace_id: workspace_id.clone(),
            label: workspace_id.clone(),
            root_path: scratch_root.clone(),
            db_path: db_path.clone().unwrap_or_else(|| session_dir.join("state.sqlite")),
        },
        audit_path,
    )));
    let core_server = session::CoreLoopbackServer::start(session_hub.clone()).map_err(std::io::Error::other)?;
    let mut runner = ae_core::runner::service::ControlledTestRunner::new(scratch_root.clone(), runs_dir);
    let _ = runner.recover_unfinished_runs();
    Ok(HostState {
        session_dir,
        workspace_id,
        scratch_root,
        snapshot_store,
        native_db_path: db_path,
        index: std::sync::Arc::new(std::sync::Mutex::new(index)),
        workspace_transition: Default::default(),
        core_server: std::sync::Arc::new(core_server),
        session_hub,
        test_runner: std::sync::Arc::new(std::sync::Mutex::new(runner)),
        test_cancel: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        watcher: watcher_runtime,
        pty: std::sync::Arc::new(pty_manager::PtyManager::new()),
        plugins: std::sync::Arc::new(plugin_host::PluginRuntimeManager::new()),
    })
}

fn snapshot_store() -> Result<SnapshotStore, String> {
    let config = |key| std::env::var_os(key).ok_or_else(|| {
        DomainError::new(ErrorCode::SourceUnavailable, format!("Missing host configuration {key}"))
            .to_envelope_json()
    });
    let bridge = PathBuf::from(config("AE_SNAPSHOT_BRIDGE")?);
    let database = PathBuf::from(config("AE_SNAPSHOT_DATABASE")?);
    let hash = config("AE_SNAPSHOT_BRIDGE_SHA256")?;
    SnapshotStore::open(bridge, database, "fixture-workspace".into(), &hash.to_string_lossy())
        .map_err(|err| err.to_envelope_json())
}

fn snapshot_smoke(state: &HostState) -> Result<serde_json::Value, String> {
    let graph = commands::load_snapshot_graph(state)?;
    let snapshot_id = graph["snapshotId"].as_str().ok_or("Missing snapshot ID")?;
    let nodes = graph["nodes"].as_array().ok_or("Missing snapshot nodes")?;
    let node = nodes.iter().find(|node| node["kind"] == "Function").ok_or("No function in snapshot")?;
    let identity_id = node["id"].as_str().ok_or("Missing function ID")?;
    let source = commands::load_snapshot_document(state, snapshot_id, identity_id)?;
    Ok(serde_json::json!({
        "smokeTest": true,
        "appInfo": build_app_info_dto(),
        "health": build_health_dto(),
        "realSubgraph": graph,
        "source": { "relativePath": source.document.relative_path, "identityId": identity_id, "range": source.range },
    }))
}
fn context_smoke(state: &HostState) -> Result<serde_json::Value, String> {
    let data = snapshot_smoke(state)?;
    let snapshot = data["realSubgraph"]["snapshotId"].as_str().ok_or("Missing snapshot")?;
    let node = data["source"]["identityId"].as_str().ok_or("Missing node")?;
    let preview = context::draft(state, snapshot, node)?;
    let id = preview["id"].as_str().ok_or("Missing draft")?;
    let hash = preview["hash"].as_str().ok_or("Missing hash")?;
    let bytes = preview["payload"].as_str().ok_or("Missing preview bytes")?;
    if ae_domain::sha256::sha256_prefixed(bytes.as_bytes()) != hash || preview["state"] != "DRAFT"
        || context::send(state, id, hash).is_ok() || context::review(state, id, "wrong-hash").is_ok() {
        return Err("Draft or hash binding failed".into());
    }
    let reviewed = context::review(state, id, hash)?;
    if reviewed["state"] != "REVIEWED" || reviewed["payload"] != preview["payload"] {
        return Err("Review changed the preview".into());
    }
    Ok(serde_json::json!({"snapshotId":snapshot,"contextId":id,"hash":hash,"state":reviewed["state"]}))
}

fn send_reviewed_fixture(state: &HostState, id: &str, hash: &str) -> Result<serde_json::Value, String> {
        let receipt = context::send(state, id, hash)?;
        if receipt["state"] != "CONFIRMED" || receipt["exactInputEcho"] != true || receipt["turnStatus"] != "completed" {
            return Err(format!("Live acceptance incomplete: state={}, echo={}, completion={}",
                receipt["state"],receipt["exactInputEcho"],receipt["turnStatus"]));
        }
        if context::send(state,id,hash)?["receipt"] != receipt["receipt"] { return Err("Replay mismatch".into()); }
    Ok(serde_json::json!({"contextId":id,"hash":hash,"state":receipt["state"],"snapshotId":receipt["snapshotId"],
        "receipt":receipt["receipt"],"turnStatus":receipt["turnStatus"],"exactInputEcho":receipt["exactInputEcho"]}))
}

fn main() -> ExitCode {
    let mode = std::env::args().nth(1).unwrap_or_default();
    if mode == "--bench-s1-02-50k" {
        let args: Vec<String> = std::env::args().skip(2).collect();
        let res = match args.as_slice() {
            [opsperf_dir] => bench::run_s1_02_50k_bench(Path::new(opsperf_dir)),
            _ => Err("Expected <opsperf_dir>".into()),
        };
        return match res {
            Ok(payload) => {
                println!("{payload}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }
    if mode == "--bench-s1-04" {
        let args: Vec<String> = std::env::args().skip(2).collect();
        let res = match args.as_slice() {
            [opsperf_dir, big_db] => bench::run_s1_04_bench(Path::new(opsperf_dir), Path::new(big_db)),
            _ => Err("Expected <opsperf_dir> <big_db_path>".into()),
        };
        return match res {
            Ok(payload) => {
                println!("{payload}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }
    if mode == "--s1-03-smoke" {
        let args: Vec<String> = std::env::args().skip(2).collect();
        let repo = locate_repo_root();
        let res = match args.as_slice() {
            [proxy_exe] => s103_smoke::run_s1_03_smoke(&repo, Path::new(proxy_exe)),
            _ => Err("Expected <ae_proxy_exe>".into()),
        };
        return match res {
            Ok(payload) => {
                println!("{payload}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }

    let state = match init_host_state() {
        Ok(state) => state,
        Err(error) => { eprintln!("Workspace initialization failed: {error}"); return ExitCode::FAILURE; }
    };
    let scratch_cleanup = if std::env::var_os("AE_WORKSPACE_ROOT").is_none() {
        state.scratch_root.parent().map(Path::to_path_buf)
    } else {
        None
    };
    if matches!(mode.as_str(), "--smoke-test" | "--context-smoke" | "--save-fixture-change" | "--graph-smoke" | "--auto-save-smoke" | "--watcher-smoke" | "--pty-smoke" | "--worktree-smoke" | "--test-runner-smoke" | "--fault-injection-smoke" | "--bench-p11" | "--send-reviewed-fixture") {
        let result = match mode.as_str() {
            "--smoke-test" => snapshot_smoke(&state),
            "--save-fixture-change" => commands::save_fixture_smoke(&state),
            "--auto-save-smoke" => commands::auto_save_smoke(&state),
            "--watcher-smoke" => watcher::watcher_smoke(&state),
            "--pty-smoke" => pty_manager::pty_smoke(&state),
            "--worktree-smoke" => {
                let result = worktree_smoke::run(&state);
                state.pty.kill_all();
                result
            }
            "--test-runner-smoke" => test_runner::test_runner_smoke(&state),
            "--fault-injection-smoke" => faults::fault_injection_smoke(&state),
            "--bench-p11" => match std::env::args().skip(2).collect::<Vec<_>>().as_slice() {
                [big_db, opsperf_dir] => bench::run_p11_bench(&state, Path::new(big_db), Path::new(opsperf_dir)),
                _ => Err("Expected <big_db_path> <opsperf_dir>".into()),
            },
            "--graph-smoke" => commands::load_snapshot_graph(&state),
            "--context-smoke" => context_smoke(&state),
            _ => match std::env::args().skip(2).collect::<Vec<_>>().as_slice() {
                [id, hash] => send_reviewed_fixture(&state, id, hash),
                _ => Err("Expected reviewed Context ID and hash".into()),
            },
        };
        drop(state);
        if let Some(dir) = scratch_cleanup {
            let _ = fs::remove_dir_all(dir);
        }
        return match result {
            Ok(payload) => {
                println!("{payload}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }

    if let Ok(store) = &state.snapshot_store {
        let _ = store.context_operation("recover", &[]);
    } else if let Some(db_path) = &state.native_db_path
        && let Ok(mut db) = ae_core::storage::StorageDb::open_read_write(db_path)
    {
        let _ = db.context_recover_on_startup(&state.workspace_id);
    }
    if mode.is_empty()
        && state.workspace_id == "fixture-workspace"
        && std::env::var_os("AE_SNAPSHOT_DATABASE").is_none()
        && std::env::var_os("AE_SNAPSHOT_BRIDGE").is_none()
    {
        let recent = ui_state::read_recent_workspaces(&state);
        workspace_ops::restore_workspace_from_recent_fast(&state, &recent);
    }
    let watcher_handle = state.watcher.clone();
    let pty_handle = state.pty.clone();
    let pty_on_close = state.pty.clone();
    let plugins_handle = state.plugins.clone();
    let plugins_on_close = state.plugins.clone();
    let bounds_path = ui_state::window_bounds_path(&state);
    let initial_bounds = ui_state::load_window_bounds(&bounds_path);
    let last_normal_bounds = std::sync::Arc::new(std::sync::Mutex::new(initial_bounds.clone()));
    let bounds_saved = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let bounds_path_on_event = bounds_path.clone();
    let last_bounds_on_event = last_normal_bounds.clone();
    let bounds_saved_on_event = bounds_saved.clone();
    let run_res = tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(state)
        .on_window_event(move |window, event| {
            if window.label() == "main" {
                match event {
                    tauri::WindowEvent::Resized(_) | tauri::WindowEvent::Moved(_) => {
                        let minimized = window.is_minimized().unwrap_or(false);
                        let maximized = window.is_maximized().unwrap_or(false);
                        if !minimized
                            && !maximized
                            && let Ok(size) = window.inner_size()
                        {
                            let pos = window.outer_position().ok();
                            let candidate = ui_state::WindowBoundsDto {
                                width: size.width,
                                height: size.height,
                                x: pos.map(|p| p.x),
                                y: pos.map(|p| p.y),
                                maximized: false,
                            };
                            if let Some(clean) = candidate.sanitized()
                                && let Ok(mut guard) = last_bounds_on_event.lock()
                            {
                                *guard = Some(clean);
                            }
                        }
                    }
                    tauri::WindowEvent::CloseRequested { .. } => {
                        let minimized = window.is_minimized().unwrap_or(false);
                        let maximized = window.is_maximized().unwrap_or(false);
                        let snapshot = if !minimized && !maximized {
                            window.inner_size().ok().map(|size| {
                                let pos = window.outer_position().ok();
                                ui_state::WindowBoundsDto {
                                    width: size.width,
                                    height: size.height,
                                    x: pos.map(|p| p.x),
                                    y: pos.map(|p| p.y),
                                    maximized: false,
                                }
                            })
                        } else {
                            let cached = last_bounds_on_event
                                .lock()
                                .ok()
                                .and_then(|g| g.clone())
                                .unwrap_or(ui_state::WindowBoundsDto {
                                    width: 1120,
                                    height: 740,
                                    x: None,
                                    y: None,
                                    maximized,
                                });
                            Some(ui_state::WindowBoundsDto { maximized, ..cached })
                        };
                        if let Some(bounds) = snapshot {
                            ui_state::save_window_bounds(&bounds_path_on_event, &bounds);
                            bounds_saved_on_event
                                .store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                    tauri::WindowEvent::Destroyed => {
                        if !bounds_saved_on_event.load(std::sync::atomic::Ordering::Relaxed)
                            && let Ok(guard) = last_bounds_on_event.lock()
                            && let Some(bounds) = guard.as_ref()
                        {
                            ui_state::save_window_bounds(&bounds_path_on_event, bounds);
                        }
                        pty_on_close.kill_all();
                        plugins_on_close.stop_all();
                    }
                    _ => {}
                }
            } else if matches!(event, tauri::WindowEvent::Destroyed) {
                pty_on_close.kill_all();
                plugins_on_close.stop_all();
            }
        })
        .setup(move |app| {
            if let Some(window) = app.get_webview_window("main") {
                if let Some(bounds) = initial_bounds {
                    let _ = window.set_size(tauri::Size::Physical(tauri::PhysicalSize::new(
                        bounds.width,
                        bounds.height,
                    )));
                    if let (Some(x), Some(y)) = (bounds.x, bounds.y) {
                        let on_screen = window.available_monitors().ok().is_some_and(|mons| {
                            mons.iter().any(|m| {
                                let p = m.position();
                                let s = m.size();
                                ui_state::position_intersects_monitor(
                                    (x, y, bounds.width, bounds.height),
                                    (p.x, p.y, s.width, s.height),
                                )
                            })
                        });
                        if on_screen {
                            let _ = window.set_position(tauri::Position::Physical(
                                tauri::PhysicalPosition::new(x, y),
                            ));
                        }
                    }
                    if bounds.maximized {
                        let _ = window.maximize();
                    }
                }
                let _ = window.show();
            }
            let host = app.state::<HostState>().inner().clone();
            watcher::spawn_background_watcher(app.handle().clone(), host);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_app_info,
            health_check,
            list_workspace_files,
            open_document,
            commands::source_requests_at_byte,
            save_document,
            resolve_byte_range,
            commands::saved_snapshot_diff,
            context::draft_context,
            context::review_context,
            context::send_context,
            context::context_status,
            test_runner::prepare_test_run,
            test_runner::approve_test_run,
            test_runner::execute_test_run,
            test_runner::cancel_test_run,
            test_runner::list_test_runs,
            get_real_subgraph,
            open_snapshot_document,
            session::list_workspaces,
            session::switch_workspace,
            session::create_workspace_session,
            session::list_sessions,
            session::revoke_session,
            session::poll_workspace_events,
            session::get_workspace_git_diff,
            watcher::list_watcher_activity,
            watcher::trigger_watcher_scan,
            workspace_ops::get_active_workspace,
            workspace_ops::list_git_worktrees,
            workspace_ops::preview_git_worktree_cleanup,
            workspace_ops::cleanup_git_worktree,
            workspace_ops::create_git_worktree,
            workspace_ops::activate_git_worktree,
            workspace_ops::compare_git_worktree,
            workspace_ops::get_git_worktree_file_diff,
            workspace_ops::preview_git_worktree_merge,
            workspace_ops::fast_forward_git_worktree,
            workspace_ops::start_git_worktree_merge,
            workspace_ops::get_worktree_merge_progress,
            workspace_ops::stage_git_worktree_resolution,
            workspace_ops::complete_git_worktree_merge,
            workspace_ops::open_local_workspace,
            workspace_ops::browse_local_directories,
            workspace_ops::search_workspace_symbols,
            workspace_ops::get_node_neighborhood,
            workspace_ops::get_file_neighborhood,
            workspace_ops::get_node_relations,
            workspace_ops::find_symbol_definition,
            file_ops::create_workspace_file,
            file_ops::create_workspace_dir,
            file_ops::rename_workspace_path,
            file_ops::delete_workspace_path,
            file_ops::reveal_in_file_manager,
            file_ops::list_env_files_cmd,
            file_ops::inspect_env_file_masked_cmd,
            file_ops::reveal_env_entry_cmd,
            file_ops::update_env_entry_cmd,
            file_ops::append_env_entry_cmd,
            file_ops::read_env_file_raw_cmd,
            file_ops::write_env_file_raw_cmd,
            ui_state::load_ui_state,
            ui_state::save_ui_state,
            ui_state::load_recent_workspaces,
            ui_state::save_recent_workspaces,
            linked_workspaces::list_linked_workspaces_cmd,
            linked_workspaces::link_workspace_dir_cmd,
            linked_workspaces::unlink_workspace_dir_cmd,
            linked_workspaces::build_cross_terminal_diff_brief_cmd,
            ui_state::get_mcp_health_report,
            ui_state::configure_cli_mcp_cmd,
            agent_registry::list_registered_agents_cmd,
            pty_manager::pty_create,
            pty_manager::pty_write,
            pty_manager::pty_inject_text,
            pty_manager::pty_resize,
            pty_manager::pty_rename,
            pty_manager::pty_close,
            pty_manager::pty_list,
            pty_manager::pty_get_recent_output,
            pty_manager::resolve_file_link,
            pty_manager::save_clipboard_image_temp,
            pty_manager::save_clipboard_text_temp,
            agent_quota::get_pty_agent_quota_cmd,
            search_git_ops::search_workspace_text,
            search_git_ops::apply_workspace_replace_cmd,
            search_git_ops::quick_open_query_cmd,
            search_git_ops::git_status_summary,
            search_git_ops::git_stage_files,
            search_git_ops::git_unstage_files,
            search_git_ops::git_discard_files,
            search_git_ops::git_commit_staged,
            search_git_ops::git_last_commit_message_cmd,
            search_git_ops::git_fetch_repo_cmd,
            search_git_ops::git_pull_repo,
            search_git_ops::git_push_repo,
            search_git_ops::git_log_history_cmd,
            search_git_ops::git_function_history_cmd,
            search_git_ops::git_commit_detail_cmd,
            search_git_ops::git_cherry_pick_cmd,
            search_git_ops::git_revert_commit_cmd,
            search_git_ops::git_reset_to_commit_cmd,
            search_git_ops::git_create_branch_at_cmd,
            search_git_ops::git_create_tag_cmd,
            search_git_ops::git_pre_commit_audit,
            search_git_ops::git_parse_conflicts,
            search_git_ops::git_blame_line_cmd,
            search_git_ops::git_semantic_split_cmd,
            search_git_ops::git_stage_group_cmd,
            search_git_ops::git_list_branches_cmd,
            search_git_ops::git_list_remote_branches_cmd,
            search_git_ops::git_switch_branch_cmd,
            search_git_ops::git_checkout_remote_branch_cmd,
            search_git_ops::git_merge_branch_cmd,
            search_git_ops::git_delete_branch_cmd,
            search_git_ops::git_list_stashes_cmd,
            search_git_ops::git_stash_push_cmd,
            search_git_ops::git_stash_apply_cmd,
            search_git_ops::git_stash_drop_cmd,
            graph_s24_ops::list_workspace_endpoints,
            graph_s24_ops::get_endpoint_chain_cmd,
            graph_s24_ops::get_impact_radius_cmd,
            graph_s24_ops::get_graph_analytics,
            graph_s24_ops::trace_error_stack_cmd,
            graph_s24_ops::get_model_endpoints_cmd,
            graph_s24_ops::preview_architecture_summary_cmd,
            graph_s24_ops::apply_agents_md_sync_cmd,
            graph_s24_ops::list_linked_endpoints_cmd,
            graph_s24_ops::get_linked_endpoint_chain_cmd,
            graph_s24_ops::get_linked_impact_radius_cmd,
            graph_s24_ops::open_linked_document_cmd,
            checkpoint_ops::checkpoint_create_cmd,
            checkpoint_ops::checkpoint_list_cmd,
            checkpoint_ops::checkpoint_restore_cmd,
            checkpoint_ops::checkpoint_preview_cmd,
            checkpoint_ops::checkpoint_diff_cmd,
            checkpoint_ops::review_interval_cmd,
            checkpoint_ops::review_reference_cmd,
            checkpoint_ops::review_note_source_cmd,
            checkpoint_ops::checkpoint_delete_cmd,
            checkpoint_ops::checkpoint_clear_all_cmd,
            checkpoint_ops::git_diff_against_main_cmd,
            commit_ai::load_ai_commit_config,
            commit_ai::save_ai_commit_config,
            commit_ai::git_generate_commit_message_cmd,
            cli_models::list_cli_models_cmd,
            session_inspector_ops::list_cli_sessions_cmd,
            session_inspector_ops::preview_cli_session_cmd,
            session_inspector_ops::terminal_timeline_cmd,
            session_inspector_ops::build_handoff_packet_cmd,
            session_inspector_ops::workspace_test_evidence,
            session_inspector_ops::redact_interval_handoff_cmd,
            session_inspector_ops::fork_cli_session_cmd,
            session_inspector_ops::refine_handoff_packet_cmd,
            plugin_host::list_installed_plugins_cmd,
            plugin_host::set_plugin_enabled_cmd,
            plugin_host::pick_plugin_zip_file_cmd,
            plugin_host::import_local_plugin_zip_cmd,
            plugin_host::uninstall_plugin_cmd,
            plugin_host::get_plugin_registry_url_cmd,
            plugin_host::set_plugin_registry_url_cmd,
            plugin_host::fetch_plugin_registry_cmd,
            plugin_host::install_registry_plugin_cmd,
            plugin_host::launch_plugin_pane_cmd,
            plugin_host::close_plugin_pane_cmd,
            plugin_host::open_plugins_dir_cmd,
            updater::check_app_update_cmd,
            updater::install_app_update_cmd,
        ])
        .run(tauri::generate_context!());
    pty_handle.kill_all();
    plugins_handle.stop_all();
    watcher_handle.stop();
    if let Some(dir) = scratch_cleanup {
        let _ = fs::remove_dir_all(dir);
    }
    match run_res {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("Tauri startup failed: {err}");
            ExitCode::FAILURE
        }
    }
}
