#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use tauri::{Emitter, Manager};
use termix::{commands, db, dropstage, storage, updater};

struct StoragePaths {
    data_dir: PathBuf,
    default_download_dir: PathBuf,
    portable: bool,
}

fn repo_data_dir() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .unwrap_or(manifest_dir)
        .join(".termix-data")
}

#[allow(dead_code)]
fn portable_data_dir(install_dir: &Path) -> PathBuf {
    install_dir.join("data")
}

#[allow(dead_code)]
fn portable_download_dir(install_dir: &Path) -> PathBuf {
    install_dir.join("downloads")
}

#[allow(dead_code)]
fn dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".termix-write-test-{}", std::process::id()));
    match fs::File::create(&probe) {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

#[allow(dead_code)]
fn copy_dir_if_missing(src: &Path, dst: &Path) -> std::io::Result<()> {
    if !src.exists() || dst.exists() {
        return Ok(());
    }
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_if_missing(&entry.path(), &target)?;
        } else if entry.file_type()?.is_file() {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// 首次切到便携目录时，把旧版 AppData 中的数据库和备份复制过来。
/// 只复制、不删除旧数据；目标目录已有数据库时不做覆盖。
#[allow(dead_code)]
fn migrate_legacy_data(legacy_dir: &Path, data_dir: &Path) -> Result<bool, String> {
    if legacy_dir == data_dir {
        return Ok(false);
    }
    let target_db = data_dir.join("termix.db");
    if target_db.exists() {
        return Ok(false);
    }
    let legacy_db = legacy_dir.join("termix.db");
    if !legacy_db.exists() {
        return Ok(false);
    }

    let tmp_db = data_dir.join("termix.db.migrating");
    fs::copy(&legacy_db, &tmp_db).map_err(|e| format!("copy legacy db failed: {e}"))?;
    fs::rename(&tmp_db, &target_db).map_err(|e| {
        let _ = fs::remove_file(&tmp_db);
        format!("move migrated db failed: {e}")
    })?;

    let legacy_backups = legacy_dir.join("backups");
    let target_backups = data_dir.join("backups");
    if let Err(e) = copy_dir_if_missing(&legacy_backups, &target_backups) {
        log::warn!(
            "storage: copied database but failed to copy backups from {}: {e}",
            legacy_backups.display()
        );
    }
    log::info!(
        "storage: migrated legacy data from {} to {}",
        legacy_dir.display(),
        data_dir.display()
    );
    Ok(true)
}

fn resolve_storage(
    debug: bool,
    install_dir: Option<&Path>,
    legacy_data_dir: &Path,
    system_download_dir: Option<&Path>,
    custom_data_dir: Option<&Path>,
) -> Result<StoragePaths, String> {
    #[cfg(not(target_os = "windows"))]
    let _ = install_dir;

    let mut standard = None;
    if debug {
        let data_dir = repo_data_dir();
        fs::create_dir_all(&data_dir).map_err(|e| format!("create data dir failed: {e}"))?;
        let default_download_dir = data_dir.join("downloads");
        let _ = fs::create_dir_all(&default_download_dir);
        standard = Some(StoragePaths {
            data_dir,
            default_download_dir,
            portable: false,
        });
    } else {
        #[cfg(target_os = "windows")]
        if let Some(install_dir) = install_dir {
            let data_dir = portable_data_dir(install_dir);
            let data_ready = fs::create_dir_all(&data_dir).is_ok() && dir_writable(&data_dir);
            if data_ready {
                match migrate_legacy_data(legacy_data_dir, &data_dir) {
                    Ok(_) => {
                        let default_download_dir = portable_download_dir(install_dir);
                        if let Err(e) = fs::create_dir_all(&default_download_dir) {
                            log::warn!(
                                "storage: create default download dir {} failed: {e}",
                                default_download_dir.display()
                            );
                        }
                        standard = Some(StoragePaths {
                            data_dir,
                            default_download_dir,
                            portable: true,
                        });
                    }
                    Err(e) => {
                        log::warn!(
                            "storage: portable migration failed ({e}); falling back to system data dir"
                        );
                    }
                }
            } else {
                log::warn!(
                    "storage: install dir {} is not writable; falling back to system data dir",
                    install_dir.display()
                );
            }
        }

        if standard.is_none() {
            fs::create_dir_all(legacy_data_dir)
                .map_err(|e| format!("create system data dir failed: {e}"))?;
            let default_download_dir = system_download_dir
                .map(Path::to_path_buf)
                .unwrap_or_else(|| legacy_data_dir.join("downloads"));
            let _ = fs::create_dir_all(&default_download_dir);
            standard = Some(StoragePaths {
                data_dir: legacy_data_dir.to_path_buf(),
                default_download_dir,
                portable: false,
            });
        }
    }
    let standard = standard.ok_or("failed to resolve standard storage paths")?;

    if let Some(custom) = custom_data_dir {
        let valid = custom.is_absolute()
            && !custom.components().any(|component| {
                matches!(
                    component,
                    std::path::Component::ParentDir | std::path::Component::CurDir
                )
            });
        if !valid {
            log::warn!(
                "storage: ignore invalid custom data dir {}",
                custom.display()
            );
            return Ok(standard);
        }
        if fs::create_dir_all(custom).is_err() || !dir_writable(custom) {
            log::warn!(
                "storage: custom data dir {} is not writable; using standard data dir",
                custom.display()
            );
            return Ok(standard);
        }
        let source = if standard.portable || debug {
            standard.data_dir.as_path()
        } else {
            legacy_data_dir
        };
        if let Err(e) = migrate_legacy_data(source, custom) {
            log::warn!(
                "storage: custom data migration failed ({e}); using standard data dir"
            );
            return Ok(standard);
        }
        return Ok(StoragePaths {
            data_dir: custom.to_path_buf(),
            default_download_dir: standard.default_download_dir,
            portable: false,
        });
    }
    Ok(standard)
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .format_timestamp_millis()
        .init();
    let app = tauri::Builder::default()
        .setup(|app| {
            let install_dir = std::env::current_exe()
                .ok()
                .and_then(|path| path.parent().map(Path::to_path_buf));
            let legacy_data_dir = app.path().app_data_dir()?;
            let config_dir = app.path().app_config_dir()?;
            let system_download_dir = app.path().download_dir().ok();
            let custom_data_dir = storage::load_custom_data_dir(&config_dir);
            let storage = resolve_storage(
                cfg!(debug_assertions),
                install_dir.as_deref(),
                &legacy_data_dir,
                system_download_dir.as_deref(),
                custom_data_dir.as_deref(),
            )?;
            let db_path = storage.data_dir.join("termix.db");
            let db = db::Db::open(db_path.to_str().ok_or("invalid db path")?)?;
            let app_state = commands::AppState::new(
                db,
                storage.data_dir,
                storage.default_download_dir,
                storage.portable,
            );
            // 键盘交互认证（2FA）需要向前端推送事件，提前注入应用句柄
            app_state.ssh.set_app_handle(app.handle().clone());
            app.manage(app_state);
            app.manage(dropstage::DropStage::new());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::session_list,
            commands::session_create,
            commands::session_update,
            commands::session_move,
            commands::session_delete,
            commands::sessions_export,
            commands::sessions_import,
            commands::ssh_config_read_default,
            commands::ssh_config_import,
            commands::backup_list,
            commands::backup_restore,
            commands::backup_now,
            commands::group_list,
            commands::group_create,
            commands::group_update,
            commands::group_delete,
            commands::session_connect,
            commands::session_connect_terminal,
            commands::session_disconnect,
            commands::auth_respond,
            commands::auth_cancel,
            commands::host_key_accept,
            commands::terminal_create,
            commands::terminal_write,
            commands::terminal_resize,
            commands::terminal_destroy,
            commands::clipboard_read_text,
            commands::history_list,
            commands::history_add,
            commands::history_clear,
            commands::sftp_list,
            commands::sftp_list_enriched,
            commands::sftp_cwd,
            commands::sftp_canonical_dir,
            commands::sftp_mkdir,
            commands::sftp_create_file,
            commands::sftp_remove,
            commands::sftp_rename,
            commands::sftp_chmod,
            commands::sftp_upload,
            commands::sftp_download,
            commands::sftp_upload_dir,
            commands::sftp_download_dir,
            commands::transfer_list,
            commands::transfer_cancel,
            commands::transfer_pause,
            commands::transfer_resume,
            commands::transfer_delete,
            commands::transfer_clear,
            commands::local_list,
            commands::local_home,
            commands::local_ensure_dir,
            commands::local_mkdir,
            commands::local_rename,
            commands::local_delete,
            commands::local_open_path,
            commands::local_reveal_path,
            dropstage::drop_stage_begin,
            dropstage::drop_stage_ensure_dir,
            dropstage::drop_stage_file_begin,
            dropstage::drop_stage_file_write,
            dropstage::drop_stage_file_finish,
            dropstage::drop_stage_end,
            dropstage::drop_stage_cleanup,
            commands::app_paths,
            commands::pick_directory,
            commands::pick_file,
            commands::data_dir_set,
            commands::download_dir_set,
            commands::snippet_list,
            commands::snippet_create,
            commands::snippet_update,
            commands::snippet_delete,
            commands::snippet_delete_many,
            commands::forward_list,
            commands::forward_create,
            commands::forward_update,
            commands::forward_delete,
            commands::forward_start,
            commands::forward_stop,
            commands::monitor_metrics,
            commands::monitor_processes,
            commands::system_info,
            commands::server_ip_addresses,
            commands::server_region,
            commands::harness_settings_get,
            commands::harness_settings_set,
            commands::harness_list,
            commands::harness_models_list,
            commands::harness_refresh,
            commands::harness_set_path,
            commands::harness_set_version,
            commands::harness_install,
            commands::harness_install_cancel,
            commands::harness_check_update,
            commands::harness_plugin_import,
            commands::harness_plugin_import_zip,
            commands::harness_plugin_install_bundled,
            commands::harness_plugin_rollback,
            commands::harness_remove,
            commands::agent_session_start,
            commands::agent_prompt,
            commands::agent_cancel,
            commands::agent_approve,
            commands::agent_session_close,
            commands::agent_history_list,
            commands::agent_history_load,
            commands::agent_history_save,
            commands::agent_history_delete,
            commands::agent_audit_list,
            commands::master_status,
            commands::master_set,
            commands::master_unlock,
            commands::master_lock,
            commands::master_clear,
            updater::check_update,
            updater::download_update,
            updater::install_update,
            updater::open_external,
            commands::confirm_exit,
        ])
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if commands::EXIT_CONFIRMED.load(Ordering::SeqCst) {
                    return;
                }
                api.prevent_close();
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
                let _ = window.emit("app-close-requested", ());
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application");
    app.run(|app_handle, event| {
        if let tauri::RunEvent::ExitRequested { api, code, .. } = event {
            if code.is_some() || commands::EXIT_CONFIRMED.load(Ordering::SeqCst) {
                return;
            }
            api.prevent_exit();
            if let Some(window) = app_handle.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
            let _ = app_handle.emit("app-close-requested", ());
        }
    });
}

#[cfg(test)]
mod storage_tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(name: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("termix-{name}-{}-{stamp}", std::process::id()))
    }

    #[test]
    fn portable_paths_are_under_install_dir() {
        let install = PathBuf::from("TermixInstall");
        assert_eq!(portable_data_dir(&install), install.join("data"));
        assert_eq!(portable_download_dir(&install), install.join("downloads"));
    }

    #[test]
    fn repo_data_dir_has_no_parent_traversal() {
        let dir = repo_data_dir();
        assert!(dir.is_absolute());
        assert!(!dir.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        }));
    }

    #[test]
    fn migrates_legacy_db_and_backups_without_overwriting() {
        let root = temp_root("migrate");
        let legacy = root.join("legacy");
        let target = root.join("data");
        fs::create_dir_all(legacy.join("backups")).unwrap();
        fs::create_dir_all(&target).unwrap();
        fs::write(legacy.join("termix.db"), b"legacy-db").unwrap();
        fs::write(legacy.join("backups").join("one.json"), b"legacy-backup").unwrap();

        assert!(migrate_legacy_data(&legacy, &target).unwrap());
        assert_eq!(fs::read(target.join("termix.db")).unwrap(), b"legacy-db");
        assert_eq!(
            fs::read(target.join("backups").join("one.json")).unwrap(),
            b"legacy-backup"
        );

        fs::write(target.join("termix.db"), b"new-db").unwrap();
        assert!(!migrate_legacy_data(&legacy, &target).unwrap());
        assert_eq!(fs::read(target.join("termix.db")).unwrap(), b"new-db");

        let _ = fs::remove_dir_all(root);
    }
}
