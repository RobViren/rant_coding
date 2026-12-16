use crate::config::write_atomic;
use serde::{Deserialize, Serialize};
use soapbox_proto::{Group, GroupId};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// User named groups, project membership and the archived set, kept in groups.toml under XDG data.
/// Archiving is only this flag: project folders never move.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Groups {
    pub archived: BTreeSet<String>,
    #[serde(rename = "group")]
    pub list: Vec<Group>,
    pub members: BTreeMap<String, GroupId>,
    #[serde(skip)]
    file: PathBuf,
}

impl Groups {
    pub fn load(file: PathBuf) -> Groups {
        let mut g: Groups =
            std::fs::read_to_string(&file).ok().and_then(|s| toml::from_str(&s).ok()).unwrap_or_default();
        g.file = file;
        g
    }

    fn save(&self) -> std::io::Result<()> {
        write_atomic(&self.file, toml::to_string(self).map_err(std::io::Error::other)?.as_bytes())
    }

    pub fn of(&self, project: &str) -> GroupId {
        self.members.get(project).copied().filter(|id| self.list.iter().any(|g| g.id == *id)).unwrap_or(0)
    }

    pub fn put(&mut self, group: Group) -> std::io::Result<()> {
        match self.list.iter_mut().find(|g| g.id == group.id) {
            Some(g) => *g = group,
            None => self.list.push(group),
        }
        self.save()
    }

    /// Returns the projects that were in it.
    pub fn delete(&mut self, id: GroupId) -> std::io::Result<Vec<String>> {
        self.list.retain(|g| g.id != id);
        let moved: Vec<String> = self.members.iter().filter(|(_, g)| **g == id).map(|(p, _)| p.clone()).collect();
        self.members.retain(|_, g| *g != id);
        self.save()?;
        Ok(moved)
    }

    pub fn assign(&mut self, project: &str, id: GroupId) -> std::io::Result<()> {
        if id == 0 {
            self.members.remove(project);
        } else if self.list.iter().any(|g| g.id == id) {
            self.members.insert(project.into(), id);
        } else {
            return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no such group"));
        }
        self.save()
    }

    pub fn set_archived(&mut self, projects: &[String], archived: bool) -> std::io::Result<()> {
        for p in projects {
            if archived {
                self.archived.insert(p.clone());
            } else {
                self.archived.remove(p);
            }
        }
        self.save()
    }
}
