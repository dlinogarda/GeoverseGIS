//! Processing results stay on disk until the user saves them or /tmp is cleaned.
//! These paths deliberately are not RAII TempFiles: a layer can still need its
//! data after the processing worker has returned, or after another tool runs.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

fn root() -> PathBuf {
    if cfg!(target_os = "linux") {
        PathBuf::from("/tmp")
    } else {
        std::env::temp_dir()
    }
}

pub fn result_path(input: &Path, tool: &str, extension: &str) -> Result<PathBuf, String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    if extension.is_empty() || !extension.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err("Invalid processing result extension".into());
    }
    let clean = |value: &str| -> String {
        value
            .chars()
            .take(80)
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    };
    let stem = clean(
        input
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("result"),
    );
    for _ in 0..100 {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos();
        let folder = root().join(format!(
            "geoversegis-result-{}-{nanos:x}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&folder) {
            Ok(()) => {
                std::fs::write(folder.join(MARKER), b"GeoverseGIS processing result v1\n")
                    .map_err(|e| e.to_string())?;
                return Ok(folder.join(format!("{stem}_{}.{}", clean(tool), extension)));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Could not create temporary processing folder: {e}")),
        }
    }
    Err("Could not allocate a unique processing result folder".into())
}

pub fn is_result(path: &Path) -> bool {
    path.parent().is_some_and(|folder| {
        folder.parent() == Some(root().as_path())
            && folder
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.starts_with("geoversegis-result-"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn results_are_unique_persistent_and_have_a_safe_filename() {
        let a = result_path(
            Path::new("/data/a strange;name.tif"),
            "raster_calculator",
            "tif",
        )
        .unwrap();
        let b = result_path(
            Path::new("/data/a strange;name.tif"),
            "raster_calculator",
            "tif",
        )
        .unwrap();
        assert_ne!(a, b);
        assert!(a.parent().unwrap().is_dir());
        assert!(is_result(&a));
        assert_eq!(
            a.file_name().unwrap(),
            "a_strange_name_raster_calculator.tif"
        );
        assert!(!is_result(Path::new("/tmp/ordinary.tif")));
        assert!(!is_result(Path::new("/data/geoversegis-result-1/file.tif")));
        assert!(result_path(Path::new("input.tif"), "test", "../tif").is_err());
        std::fs::write(&a, "result data").unwrap();
        assert!(
            a.exists(),
            "result was deleted before a layer could load it"
        );
        std::fs::remove_dir_all(a.parent().unwrap()).unwrap();
        std::fs::remove_dir_all(b.parent().unwrap()).unwrap();
    }
}

const MARKER: &str = ".geoversegis-result";

/// Only marked result folders are eligible; another running GeoverseGIS
/// process owns its folders and must never have them cleared by this one.
pub fn unused_results(protected: &[PathBuf]) -> Vec<PathBuf> {
    std::fs::read_dir(root())
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|folder| removable(folder, protected))
        .collect()
}

fn removable(folder: &Path, protected: &[PathBuf]) -> bool {
    if !folder
        .symlink_metadata()
        .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
        || folder.parent() != Some(root().as_path())
        || std::fs::read(folder.join(MARKER)).ok().as_deref()
            != Some(b"GeoverseGIS processing result v1\n")
    {
        return false;
    }
    let Some(name) = folder.file_name().and_then(|v| v.to_str()) else {
        return false;
    };
    let Some(pid) = name
        .strip_prefix("geoversegis-result-")
        .and_then(|n| n.split('-').next())
        .and_then(|n| n.parse::<u32>().ok())
    else {
        return false;
    };
    if cfg!(target_os = "linux")
        && pid != std::process::id()
        && Path::new("/proc").join(pid.to_string()).exists()
    {
        return false;
    }
    !protected.iter().any(|path| {
        path.starts_with(folder)
            || path
                .canonicalize()
                .ok()
                .is_some_and(|p| p.starts_with(folder))
    })
}

pub fn clear_results(candidates: &[PathBuf], protected: &[PathBuf]) -> Result<usize, String> {
    let mut count = 0;
    for folder in candidates {
        if removable(folder, protected) {
            std::fs::remove_dir_all(folder)
                .map_err(|e| format!("Could not clear {}: {e}", folder.display()))?;
            count += 1;
        }
    }
    Ok(count)
}

#[cfg(test)]
mod cleanup_tests {
    use super::*;
    #[test]
    fn clearing_keeps_loaded_results_unmarked_folders_and_unrelated_files() {
        let keep = result_path(Path::new("loaded.tif"), "test", "tif").unwrap();
        let unused = result_path(Path::new("unused.tif"), "test", "tif").unwrap();
        let foreign = result_path(Path::new("unmarked.tif"), "test", "tif").unwrap();
        std::fs::write(&keep, b"keep").unwrap();
        std::fs::write(&unused, b"delete").unwrap();
        std::fs::write(&foreign, b"unmarked data").unwrap();
        std::fs::remove_file(foreign.parent().unwrap().join(MARKER)).unwrap();
        let candidates = vec![
            keep.parent().unwrap().to_path_buf(),
            unused.parent().unwrap().to_path_buf(),
            foreign.parent().unwrap().to_path_buf(),
            root(),
        ];
        assert_eq!(
            clear_results(&candidates, std::slice::from_ref(&keep)).unwrap(),
            1
        );
        assert!(keep.exists());
        assert!(!unused.exists());
        assert!(foreign.exists());
        assert!(root().is_dir());
        std::fs::remove_dir_all(keep.parent().unwrap()).unwrap();
        std::fs::remove_dir_all(foreign.parent().unwrap()).unwrap();
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn another_running_process_keeps_its_result_folder() {
        let mut other = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let folder = root().join(format!(
            "geoversegis-result-{}-cleanup-test-{}",
            other.id(),
            std::process::id()
        ));
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join(MARKER), b"GeoverseGIS processing result v1\n").unwrap();
        assert_eq!(
            clear_results(std::slice::from_ref(&folder), &[]).unwrap(),
            0
        );
        other.kill().unwrap();
        other.wait().unwrap();
        assert_eq!(
            clear_results(std::slice::from_ref(&folder), &[]).unwrap(),
            1
        );
    }
}
