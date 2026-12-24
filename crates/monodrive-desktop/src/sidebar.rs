//! The sidebar's Locations: which drives, cloud folders and servers it lists,
//! in what order and by what names. All three are GPUI's own preferences,
//! kept in the settings file both desktops share.

use crate::{browse::store, settings};
use monodrive_core::{
    cloud::{self, Quota},
    volumes::{self, Volume, VolumeId},
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Drive {
    Volume(VolumeId),
    Path(PathBuf),
}

impl Drive {
    fn of(volume: &Volume) -> Self {
        match &volume.id {
            Some(id) if !volume.startup => Self::Volume(id.clone()),
            _ => Self::Path(volume.mount.clone()),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Place {
    Drive(Drive),
    Server(String),
    AirDrop,
    LocalSend,
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
struct NamedDrive {
    name: String,
    drive: Drive,
}

#[derive(Clone, Deserialize, Serialize)]
struct NamedPlace {
    name: String,
    #[serde(flatten)]
    place: Place,
}

/// A row of Locations. `id` is what the settings file calls it.
#[derive(Serialize)]
pub(crate) struct Location {
    id: String,
    kind: Kind,
    name: String,
    /// What it's called before it's renamed.
    own: String,
    path: PathBuf,
    hidden: bool,
    network: bool,
    read_only: bool,
    ejects: bool,
    /// How full a drive is, from 0 to 1.
    used: Option<f32>,
    free: u64,
    total: u64,
    /// Its provider can say what's left, which takes a while.
    pub(crate) reports: bool,
}

#[derive(Clone, Copy, PartialEq, Serialize)]
pub(crate) enum Kind {
    Drive,
    Cloud,
    Server,
    AirDrop,
    LocalSend,
}

/// What Edit, or a row's menu, does to Locations.
#[derive(Deserialize)]
pub(crate) enum Edit {
    Arrange {
        order: Vec<String>,
    },
    Hide {
        id: String,
        name: String,
        hide: bool,
    },
    /// An empty name gives it back its own.
    Rename {
        id: String,
        name: String,
        own: String,
    },
    MoveFavorite {
        from: usize,
        to: usize,
    },
}

fn place(id: &str) -> Result<Place, String> {
    serde_json::from_str(id).map_err(|error| error.to_string())
}

fn fullness(volume: &Volume) -> Option<f32> {
    (volume.total > 0)
        .then(|| (volume.total.saturating_sub(volume.free) as f64 / volume.total as f64) as f32)
}

#[derive(Serialize)]
pub(crate) struct Hidden {
    id: String,
    name: String,
}

/// Every location, hidden ones marked, in the order they're drawn: the saved
/// one, then the startup disk, the cloud folders, the other drives, the
/// servers, AirDrop and LocalSend.
pub(crate) fn locations() -> Result<Vec<Location>, String> {
    let saved = settings::load()?;
    let hidden: Vec<NamedDrive> = saved.get("hidden_drives");
    let names: Vec<NamedPlace> = saved.get("location_names");
    let order: Vec<Place> = saved.get("location_order");
    let volumes = volumes::list();
    let row = |place: Place, kind: Kind, own: String, path: PathBuf| {
        let name = names.iter().find(|named| named.place == place);
        Location {
            id: serde_json::to_string(&place).unwrap_or_default(),
            hidden: matches!(&place, Place::Drive(drive) if hidden.iter().any(|h| h.drive == *drive)),
            name: name.map_or_else(|| own.clone(), |named| named.name.clone()),
            kind,
            own,
            path,
            network: false,
            read_only: false,
            ejects: false,
            used: None,
            free: 0,
            total: 0,
            reports: false,
        }
    };
    let drive = |volume: &Volume| Location {
        network: volume.network,
        read_only: volume.read_only,
        ejects: volume.ejects(),
        used: fullness(volume),
        free: volume.free,
        total: volume.total,
        ..row(
            Place::Drive(Drive::of(volume)),
            Kind::Drive,
            volume.name.clone(),
            volume.mount.clone(),
        )
    };
    let shown = |volume: &&Volume| volume.mount.to_str().is_some();
    let mut rows: Vec<Location> = Vec::new();
    rows.extend(
        volumes
            .iter()
            .filter(shown)
            .filter(|v| v.startup)
            .map(drive),
    );
    for folder in cloud::folders(&monodrive_core::expand_home("~")) {
        if folder.path.to_str().is_some() {
            rows.push(Location {
                reports: folder.reports_free_space(),
                ..row(
                    Place::Drive(Drive::Path(folder.path.clone())),
                    Kind::Cloud,
                    folder.name,
                    folder.path,
                )
            });
        }
    }
    rows.extend(
        volumes
            .iter()
            .filter(shown)
            .filter(|v| !v.startup)
            .map(drive),
    );
    for server in store()?.remotes()? {
        rows.push(row(
            Place::Server(server.id.clone()),
            Kind::Server,
            server.id,
            PathBuf::new(),
        ));
    }
    if cfg!(target_os = "macos") {
        rows.push(row(
            Place::AirDrop,
            Kind::AirDrop,
            "AirDrop".into(),
            PathBuf::new(),
        ));
    }
    if saved.get("localsend") {
        rows.push(row(
            Place::LocalSend,
            Kind::LocalSend,
            "LocalSend".into(),
            PathBuf::new(),
        ));
    }
    let order: Vec<String> = order
        .iter()
        .filter_map(|place| serde_json::to_string(place).ok())
        .collect();
    rows.sort_by_key(|row| {
        order
            .iter()
            .position(|id| *id == row.id)
            .unwrap_or(usize::MAX)
    });
    Ok(rows)
}

/// What each cloud folder's provider says is left, by the folder's path:
/// nothing when it couldn't be read.
pub(crate) fn cloud_space() -> Vec<(PathBuf, Option<u64>)> {
    cloud::folders(&monodrive_core::expand_home("~"))
        .into_iter()
        .filter(|folder| folder.reports_free_space())
        .filter_map(|folder| {
            let free = match cloud::free_space(&folder)? {
                Quota::Free(bytes) => Some(bytes),
                Quota::Failed => None,
            };
            Some((folder.path, free))
        })
        .collect()
}

/// What Locations leaves out, connected or not.
pub(crate) fn hidden() -> Result<Vec<Hidden>, String> {
    let saved: Vec<NamedDrive> = settings::load()?.get("hidden_drives");
    Ok(saved
        .into_iter()
        .map(|hidden| Hidden {
            id: serde_json::to_string(&Place::Drive(hidden.drive)).unwrap_or_default(),
            name: hidden.name,
        })
        .collect())
}

pub(crate) fn edit(edit: Edit) -> Result<(), String> {
    match edit {
        Edit::Arrange { order } => {
            let mut order = order
                .iter()
                .map(|id| place(id))
                .collect::<Result<Vec<_>, _>>()?;
            settings::update("location_order", |saved: &mut Vec<Place>| {
                // A drive that isn't mounted keeps its place after the rest.
                saved.retain(|place| !order.contains(place));
                order.append(saved);
                *saved = order;
            })
        }
        Edit::Hide { id, name, hide } => {
            let Place::Drive(drive) = place(&id)? else {
                return Err("Only drives and cloud folders hide.".into());
            };
            settings::update("hidden_drives", |saved: &mut Vec<NamedDrive>| {
                saved.retain(|hidden| hidden.drive != drive);
                if hide {
                    saved.push(NamedDrive { name, drive });
                }
            })
        }
        Edit::Rename { id, name, own } => {
            let place = place(&id)?;
            let name = name.trim().to_owned();
            settings::update("location_names", |saved: &mut Vec<NamedPlace>| {
                saved.retain(|named| named.place != place);
                if !name.is_empty() && name != own {
                    saved.push(NamedPlace { name, place });
                }
            })
        }
        Edit::MoveFavorite { from, to } => {
            let (store, volumes) = (store()?, volumes::list());
            let favorites = store.places(&volumes)?;
            let place = favorites.get(from).ok_or("That favorite is gone.")?;
            match place.at() {
                Some(path) => store.pin(path, Some(to), &volumes).map(drop),
                None => store.move_favorite(&place.favorite, to),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_read_and_write_as_gpui_saves_them() {
        let saved =
            r#"[{"name":"Work","drive":{"volume":{"uuid":"A-1"}}},{"name":"Box","server":"box"}]"#;
        let names: Vec<NamedPlace> = serde_json::from_str(saved).unwrap();
        assert!(names[0].place == Place::Drive(Drive::Volume(VolumeId::Uuid("A-1".into()))));
        assert!(names[1].place == Place::Server("box".into()));
        assert_eq!(serde_json::to_string(&names).unwrap(), saved);
        let order: Vec<Place> =
            serde_json::from_str(r#"["air_drop",{"drive":{"path":"/"}}]"#).unwrap();
        assert!(order == [Place::AirDrop, Place::Drive(Drive::Path("/".into()))]);
    }
}
