use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StorageConfig {
    data_dir: Option<String>,
}

fn config_path(config_dir: &Path) -> PathBuf {
    config_dir.join("storage.json")
}

pub fn load_custom_data_dir(config_dir: &Path) -> Option<PathBuf> {
    let raw = fs::read_to_string(config_path(config_dir)).ok()?;
    let config: StorageConfig = serde_json::from_str(&raw).ok()?;
    let path = PathBuf::from(config.data_dir?);
    path.is_absolute().then_some(path)
}

pub fn save_custom_data_dir(config_dir: &Path, data_dir: Option<&Path>) -> Result<(), String> {
    fs::create_dir_all(config_dir).map_err(|e| format!("创建配置目录失败：{e}"))?;
    let path = config_path(config_dir);
    let tmp = path.with_extension("json.tmp");
    let config = StorageConfig {
        data_dir: data_dir.map(|dir| dir.to_string_lossy().into_owned()),
    };
    let json = serde_json::to_vec_pretty(&config).map_err(|e| e.to_string())?;
    fs::write(&tmp, json).map_err(|e| format!("写入存储配置失败：{e}"))?;
    if fs::rename(&tmp, &path).is_err() {
        fs::copy(&tmp, &path).map_err(|e| format!("保存存储配置失败：{e}"))?;
        let _ = fs::remove_file(&tmp);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_data_dir_roundtrip() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "termix-storage-config-{}-{}",
            std::process::id(),
            stamp
        ));
        fs::create_dir_all(&root).unwrap();
        let custom = root.join("custom-data");
        save_custom_data_dir(&root, Some(&custom)).unwrap();
        assert_eq!(load_custom_data_dir(&root), Some(custom));
        save_custom_data_dir(&root, None).unwrap();
        assert_eq!(load_custom_data_dir(&root), None);
        let _ = fs::remove_dir_all(root);
    }
}
