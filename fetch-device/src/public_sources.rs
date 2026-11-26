// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! The prebuilt files of the public sources that the device tree and the vendor tree of a device
//! declare, placed into the tree by fetch-public-sources once the projects are synced.

use std::fmt;
use std::io;
use std::iter;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};

use repo_checkout::TreePath;

const FETCH_PUBLIC_SOURCES: &str = "fetch-public-sources";

/// The directory of every device tree, `device/<maker>/<device>`.
const DEVICE_TREES: &str = "device";

/// The directory of the vendor tree of each device tree, `vendor/<maker>/<device>`.
const VENDOR_TREES: &str = "vendor";

/// The trees that declare the public sources of the device whose tree is `device_tree`: the device
/// tree, and the vendor tree of the same maker and device where the source tree has one.
pub fn declaring_trees(top: &Path, device_tree: &TreePath) -> Vec<TreePath> {
    let vendor_tree = Path::new(device_tree.as_str())
        .strip_prefix(DEVICE_TREES)
        .ok()
        .and_then(|maker_and_device| {
            Path::new(VENDOR_TREES)
                .join(maker_and_device)
                .into_os_string()
                .into_string()
                .ok()
        })
        .and_then(|path| TreePath::new(path).ok())
        .filter(|vendor_tree| top.join(vendor_tree).is_dir());
    iter::once(device_tree.clone()).chain(vendor_tree).collect()
}

/// Why fetch-public-sources failed.
#[derive(Debug)]
pub enum PublicSourcesError {
    Start(io::Error),
    Failed(ExitStatus),
}

impl fmt::Display for PublicSourcesError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Start(error) => write!(
                formatter,
                "{FETCH_PUBLIC_SOURCES} could not be started ({error}). Run fetch-device in the \
                 build environment, which has {FETCH_PUBLIC_SOURCES} on its PATH."
            ),
            Self::Failed(status) => write!(
                formatter,
                "{FETCH_PUBLIC_SOURCES} failed ({status}). Fix the cause printed above and run \
                 {FETCH_PUBLIC_SOURCES} place with the paths of the device projects."
            ),
        }
    }
}

impl std::error::Error for PublicSourcesError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Start(error) => Some(error),
            Self::Failed(_) => None,
        }
    }
}

/// Place the prebuilt files of the public sources declared in `paths` into the tree at `top`.
pub fn place(
    top: &Path,
    paths: impl IntoIterator<Item = TreePath>,
) -> Result<(), PublicSourcesError> {
    let status = Command::new(FETCH_PUBLIC_SOURCES)
        .arg("place")
        .args(paths.into_iter().map(|path| path.as_str().to_owned()))
        .current_dir(top)
        .stdin(Stdio::null())
        .status()
        .map_err(PublicSourcesError::Start)?;
    if status.success() {
        Ok(())
    } else {
        Err(PublicSourcesError::Failed(status))
    }
}
