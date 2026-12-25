use super::pack;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

fn absolute(path: &Path) -> Result<PathBuf, String> {
    std::path::absolute(path).map_err(|e| e.to_string())
}

/// In a project, use its actual assets root (also works in a packaged player).
/// A standalone .ges outside a project gets a portable sibling assets tree.
pub(super) fn asset_root(scene: &Path) -> Result<PathBuf, String> {
    let p = absolute(scene)?;
    let parent = p.parent().ok_or("сцене нужна родительская папка")?;
    Ok(parent
        .ancestors()
        .find(|p| {
            p.file_name()
                .and_then(|v| v.to_str())
                .is_some_and(|s| s.eq_ignore_ascii_case("assets"))
        })
        .map(Path::to_owned)
        .unwrap_or_else(|| parent.join("assets")))
}

fn valid_char(c: char) -> bool {
    !c.is_control() && !r#"<>:"/\|?*"#.contains(c)
}
fn safe_leaf(s: &str) -> bool {
    let dev = s
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    !(s.is_empty()
        || s.starts_with('.')
        || s.ends_with(['.', ' '])
        || !s.chars().all(valid_char)
        || ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&dev.as_str())
        || ((dev.starts_with("COM") || dev.starts_with("LPT"))
            && dev.chars().skip(3).count() == 1
            && dev
                .chars()
                .last()
                .is_some_and(|c| c.is_ascii_digit() || "¹²³".contains(c))))
}
pub(super) fn safe_name(s: &str) -> String {
    let s: String = s
        .chars()
        .take(78)
        .map(|c| if valid_char(c) { c } else { '_' })
        .collect();
    let s = s.trim_matches(['.', ' ']);
    if s.is_empty() {
        "mesh".into()
    } else if safe_leaf(s) {
        s.into()
    } else {
        format!("_{s}")
    }
}

fn not_link(p: &Path) -> Result<(), String> {
    match fs::symlink_metadata(p) {
        Ok(m) => {
            #[cfg(windows)]
            let link = {
                use std::os::windows::fs::MetadataExt;
                m.file_attributes() & 0x400 != 0
            };
            #[cfg(not(windows))]
            let link = m.file_type().is_symlink();
            if link {
                Err(format!(
                    "GEI: ссылка/reparse point запрещена: {}",
                    p.display()
                ))
            } else {
                Ok(())
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", p.display())),
    }
}

pub(crate) fn valid_rel(rel: &str) -> bool {
    let mut parts = rel.split('/');
    parts.next() == Some("instance")
        && parts.next().is_some_and(safe_leaf)
        && parts
            .next()
            .is_some_and(|s| safe_leaf(s) && s.ends_with(".gei"))
        && parts.next().is_none()
}
pub(super) fn checked_file(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let v = rel.split('/');
    if !valid_rel(rel) {
        return Err(format!("небезопасный путь GEI: {rel}"));
    }
    let mut path = root.to_owned();
    not_link(&path)?;
    for s in v {
        path.push(s);
        not_link(&path)?;
    }
    Ok(path)
}

pub(super) fn claim_scene_directory(scene: &Path) -> Result<(PathBuf, String), String> {
    let p = absolute(scene)?;
    let root = asset_root(&p)?;
    let base = safe_name(
        p.file_stem()
            .and_then(|s| s.to_str())
            .ok_or("неверное имя сцены")?,
    );
    let rel = p.strip_prefix(&root).ok().unwrap_or(&p);
    let identity = rel.to_string_lossy().replace('\\', "/");
    #[cfg(windows)]
    let identity = identity.to_lowercase();
    let key = pack::checksum(identity.as_bytes());
    let owner = key.to_le_bytes();
    not_link(&root)?;
    let instance = root.join("instance");
    not_link(&instance)?;
    fs::create_dir_all(&instance).map_err(|e| format!("{}: {e}", instance.display()))?;
    for folder in [base.clone(), format!("{base}~{key:016x}")] {
        let dir = instance.join(&folder);
        not_link(&dir)?;
        fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let marker = dir.join(".gei-scene");
        not_link(&marker)?;
        match fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&marker)
        {
            Ok(mut f) => {
                f.write_all(&owner)
                    .and_then(|()| f.sync_all())
                    .map_err(|e| e.to_string())?;
                return Ok((root, folder));
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                let mut prev = [0; 8];
                let mut f = fs::File::open(&marker).map_err(|e| e.to_string())?;
                f.read_exact(&mut prev)
                    .map_err(|e| format!("метка папки GEI: {e}"))?;
                if prev == owner {
                    return Ok((root, folder));
                }
            }
            Err(e) => return Err(format!("{}: {e}", marker.display())),
        }
    }
    Err(format!("коллизия папок расселения: {base}"))
}

pub(super) fn mesh_file(
    root: &Path,
    dir: &str,
    identity: &str,
    label: &str,
) -> Result<(PathBuf, String, u64), String> {
    let key = pack::checksum(identity.as_bytes());
    for name in [format!("{label}.gei"), format!("{label}~{key:016x}.gei")] {
        let rel = format!("instance/{dir}/{name}");
        let path = checked_file(root, &rel)?;
        match pack::identity(&path)? {
            None => return Ok((path, rel, key)),
            Some(stored) if stored == key => return Ok((path, rel, key)),
            _ => {}
        }
    }
    Err(format!("коллизия имени меша GEI: {label}"))
}
