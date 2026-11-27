// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! The naming rule of device trees: the repository `android_device_<manufacturer>_<device>` is
//! checked out at `device/<manufacturer>/<device>`.

use repo_checkout::{DeviceName, TreePath};

use crate::walk::{Project, ServerRemote};

const REPOSITORY_PREFIX: &str = "android_device_";

/// The repository name of the device tree, with a placeholder for the manufacturer.
pub fn repository_pattern(device: &DeviceName) -> String {
    format!("{REPOSITORY_PREFIX}<manufacturer>_{device}")
}

/// Finds the device trees of `device` already in a manifest, by path or by name.
pub fn find_tracked<'a>(tracked: &'a [Project], device: &DeviceName) -> Vec<&'a Project> {
    tracked
        .iter()
        .filter(|project| {
            project.path.is_device_tree_of(device) || manufacturer(&project.name, device).is_some()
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
            Some(Project {
                name: name.clone(),
                path: TreePath::device_tree(manufacturer(name, device)?, device)?,
                remote: server.name.clone(),
                revision: server.branch.clone(),
                upstream: None,
                clone_depth: None,
            })
        })
        .collect()
}

fn manufacturer<'a>(repository: &'a str, device: &DeviceName) -> Option<&'a str> {
    repository
        .strip_prefix(REPOSITORY_PREFIX)?
        .strip_suffix(device.as_str())?
        .strip_suffix('_')
}
