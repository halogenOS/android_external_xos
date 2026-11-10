// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! The naming rule of device trees: the repository `android_device_<manufacturer>_<device>` is
//! checked out at `device/<manufacturer>/<device>`.

use std::fmt;
use std::path::{Component, Path};

use crate::walk::{Project, ServerRemote, TreePath};

const REPOSITORY_PREFIX: &str = "android_device_";
const DIRECTORY: &str = "device";

/// The name of a device as lunch knows it.
pub struct DeviceName(String);

impl DeviceName {
    /// Accepts a name that is one directory name, as the checkout path needs.
    pub fn new(name: String) -> Option<Self> {
        is_one_directory_name(&name).then_some(Self(name))
    }
}

impl fmt::Display for DeviceName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// The repository name of the device tree, with a placeholder for the manufacturer.
pub fn repository_pattern(device: &DeviceName) -> String {
    format!("{REPOSITORY_PREFIX}<manufacturer>_{device}")
}

/// Finds the device trees of `device` already in a manifest, by path or by name.
pub fn find_tracked<'a>(tracked: &'a [Project], device: &DeviceName) -> Vec<&'a Project> {
    tracked
        .iter()
        .filter(|project| {
            is_device_path(&project.path, device) || manufacturer(&project.name, device).is_some()
        })
        .collect()
}

/// Finds the device trees of `device` among the repository names of the server.
pub fn find_on_server<'a>(
    names: impl IntoIterator<Item = &'a String>,
    device: &DeviceName,
    server: &ServerRemote,
) -> Vec<Project> {
    names
        .into_iter()
        .filter_map(|name| {
            let manufacturer = manufacturer(name, device)?;
            Some(Project {
                name: name.clone(),
                path: TreePath::new(format!("{DIRECTORY}/{manufacturer}/{device}")).ok()?,
                remote: server.name.clone(),
                revision: server.branch.clone(),
            })
        })
        .collect()
}

fn manufacturer<'a>(repository: &'a str, device: &DeviceName) -> Option<&'a str> {
    let manufacturer = repository
        .strip_prefix(REPOSITORY_PREFIX)?
        .strip_suffix(device.0.as_str())?
        .strip_suffix('_')?;
    is_one_directory_name(manufacturer).then_some(manufacturer)
}

fn is_device_path(path: &TreePath, device: &DeviceName) -> bool {
    let mut parts = path.as_str().split('/');
    parts.next() == Some(DIRECTORY)
        && parts.next().is_some()
        && parts.next() == Some(device.0.as_str())
        && parts.next().is_none()
}

fn is_one_directory_name(name: &str) -> bool {
    matches!(
        Path::new(name).components().collect::<Vec<_>>()[..],
        [Component::Normal(component)] if component.to_str() == Some(name)
    )
}
