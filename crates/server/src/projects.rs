use crate::config::home;
use soapbox_proto::{Entry, Project, SessionState};
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const ARCHIVE: &str = ".archive";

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

fn scan(dir: &Path, archived: bool, out: &mut Vec<Project>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.starts_with('.') && e.path().is_dir() {
            out.push(Project {
                active_ms: activity(&e.path()),
                name,
                archived,
                session: SessionState::Stopped,
                context: 0,
                group: 0,
            });
        }
    }
}

/// Every project, most recently active first; session state and context are left for the caller to fill.
pub fn list(root: &Path) -> Vec<Project> {
    let mut out = Vec::new();
    scan(root, false, &mut out);
    scan(&root.join(ARCHIVE), true, &mut out);
    out.sort_by_key(|p| std::cmp::Reverse(p.active_ms));
    out
}

pub fn get(root: &Path, name: &str) -> Option<Project> {
    list(root).into_iter().find(|p| p.name == name)
}

fn valid(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.contains('/') && name != ".."
}

/// The live (not archived) project dir, symlinks resolved.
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
    if root.join(name).exists() || root.join(ARCHIVE).join(name).exists() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "project exists"));
    }
    std::fs::create_dir_all(root.join(name))
}

/// Moves the entry (dir or symlink) into or out of the archive dir; nothing is ever deleted.
pub fn archive(root: &Path, name: &str, archived: bool) -> io::Result<()> {
    if !valid(name) {
        return Err(invalid("bad project name"));
    }
    let (live, arch) = (root.join(name), root.join(ARCHIVE).join(name));
    let (from, to) = if archived { (live, arch) } else { (arch, live) };
    if to.symlink_metadata().is_ok() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "target exists"));
    }
    std::fs::create_dir_all(root.join(ARCHIVE))?;
    std::fs::rename(from, to)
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
