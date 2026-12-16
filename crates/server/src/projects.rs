use crate::config::home;
use soapbox_proto::{Entry, Project, SessionState};
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const OLD_ARCHIVE: &str = ".archive";

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg)
}

/// Claude's session dir for a cwd: the real path with every non alphanumeric char replaced by '-'.
pub fn jsonl_dir(real: &Path) -> PathBuf {
    let slug: String =
        real.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    home().join(".claude/projects").join(slug)
}

fn mtime_ms(p: &Path) -> u64 {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .map_or(0, |t| t.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64)
}

fn activity(dir: &Path) -> u64 {
    let Ok(real) = dir.canonicalize() else { return 0 };
    let newest = std::fs::read_dir(jsonl_dir(&real))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
        .map(|e| mtime_ms(&e.path()))
        .max();
    newest.unwrap_or_else(|| mtime_ms(&real))
}

/// Every project, most recently active first; archived, session state, context and group are left for the caller.
pub fn list(root: &Path) -> Vec<Project> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.starts_with('.') && e.path().is_dir() {
            out.push(Project {
                active_ms: activity(&e.path()),
                name,
                archived: false,
                session: SessionState::Stopped,
                context: 0,
                group: 0,
            });
        }
    }
    out.sort_by_key(|p| std::cmp::Reverse(p.active_ms));
    out
}

pub fn get(root: &Path, name: &str) -> Option<Project> {
    list(root).into_iter().find(|p| p.name == name)
}

fn valid(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.contains('/') && name != ".."
}

/// The project dir, symlinks resolved.
pub fn path(root: &Path, name: &str) -> io::Result<PathBuf> {
    if !valid(name) {
        return Err(invalid("bad project name"));
    }
    root.join(name).canonicalize()
}

pub fn create(root: &Path, name: &str) -> io::Result<()> {
    if !valid(name) || !name.chars().all(|c| c.is_ascii_alphanumeric() || "-_ ".contains(c)) {
        return Err(invalid("project names are letters, digits, space, - and _"));
    }
    if root.join(name).exists() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "project exists"));
    }
    std::fs::create_dir_all(root.join(name))
}

/// Archiving once moved projects into <root>/.archive; moves them back and returns their names.
/// A name already taken at the top level stays put; nothing is ever deleted.
pub fn migrate_old_archive(root: &Path) -> Vec<String> {
    let old = root.join(OLD_ARCHIVE);
    let mut moved = Vec::new();
    for e in std::fs::read_dir(&old).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let to = root.join(&name);
        if to.symlink_metadata().is_ok() {
            log!("archive.migrate.conflict", name = name);
        } else if let Err(err) = std::fs::rename(e.path(), &to) {
            log!("archive.migrate.fail", name = name, err = err);
        } else {
            moved.push(name);
        }
    }
    let _ = std::fs::remove_dir(&old);
    moved
}

/// Resolves `rel` inside the project and refuses anything that lands outside it, via .. or a symlink.
pub fn jail(root: &Path, project: &str, rel: &str) -> io::Result<PathBuf> {
    let base = path(root, project)?;
    let p = base.join(rel.trim_start_matches('/')).canonicalize()?;
    if !p.starts_with(&base) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "outside project"));
    }
    Ok(p)
}

pub fn browse_list(root: &Path, project: &str, rel: &str) -> io::Result<Vec<Entry>> {
    let mut out: Vec<Entry> = std::fs::read_dir(jail(root, project, rel)?)?
        .flatten()
        .map(|e| {
            let m = std::fs::metadata(e.path()).ok();
            Entry {
                name: e.file_name().to_string_lossy().into_owned(),
                dir: m.as_ref().is_some_and(|m| m.is_dir()),
                size: m.map_or(0, |m| m.len()),
            }
        })
        .collect();
    out.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.cmp(&b.name)));
    Ok(out)
}

pub const READ_MAX: u32 = 1 << 20;

pub fn browse_read(root: &Path, project: &str, rel: &str, offset: u64, len: u32) -> io::Result<(u64, Vec<u8>)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(jail(root, project, rel)?)?;
    let total = f.metadata()?.len();
    f.seek(SeekFrom::Start(offset))?;
    let mut data = Vec::new();
    f.take(len.min(READ_MAX) as u64).read_to_end(&mut data)?;
    Ok((total, data))
}
