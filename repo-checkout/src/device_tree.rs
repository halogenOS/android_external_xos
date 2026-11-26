// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

use std::fmt;
use std::path::{Component, Path};

use crate::tree_path::TreePath;

/// The directory of the device trees, each at `device/<manufacturer>/<device>`.
pub const DEVICE_DIRECTORY: &str = "device";

/// The directory of the vendor trees, each at `vendor/<manufacturer>/<device>`.
pub const VENDOR_DIRECTORY: &str = "vendor";

/// The name of a device as lunch knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceName(String);

impl DeviceName {
    /// Accepts a name that is one directory name, as the device tree path needs.
    #[must_use]
    pub fn new(name: String) -> Option<Self> {
        is_one_directory_name(&name).then_some(Self(name))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for DeviceName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl TreePath {
    /// The path of the tree of `device` by `manufacturer`, or `None` when `manufacturer` is not
    /// one directory name.
    #[must_use]
    pub fn device_tree(manufacturer: &str, device: &DeviceName) -> Option<Self> {
        is_one_directory_name(manufacturer)
            .then(|| Self::new(format!("{DEVICE_DIRECTORY}/{manufacturer}/{device}")).ok())
            .flatten()
    }

    #[must_use]
    pub fn is_device_tree_of(&self, device: &DeviceName) -> bool {
        matches!(
            self.as_str().split('/').collect::<Vec<_>>()[..],
            [DEVICE_DIRECTORY, _manufacturer, name] if name == device.as_str()
        )
    }
}

fn is_one_directory_name(name: &str) -> bool {
    matches!(
        Path::new(name).components().collect::<Vec<_>>()[..],
        [Component::Normal(component)] if component.to_str() == Some(name)
    )
}
