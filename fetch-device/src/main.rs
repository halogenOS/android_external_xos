// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! Adds the tree of a device and every repository it depends on to the local manifest of a
//! repo checkout, and syncs them.

#![forbid(unsafe_code)]

mod device;
mod error;
mod manifest;
mod public_sources;
mod repo;
mod server;
mod walk;

use std::env;
use std::fs;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use device::DeviceName;
use error::{DependencyError, DependencyFailure, FetchError, joined};
use manifest::{LOCAL_MANIFEST_DIRECTORY, LOCAL_MANIFEST_NAME, ManifestSummary};
use server::{BranchLookup, Forgejo};
use walk::{
    DEPENDENCY_FILE, Dependency, DependencyWalk, Project, ServerRemote, TreePath, WalkRound,
};

/// The manifest project whose remote fetches from the server that holds the device trees.
const SERVER_PROJECT_PATH: &str = "external/xos";

const USAGE: &str = "Usage: fetch-device [--dry-run] [--if-tracked] <device>\n\n\
Finds the device tree of <device> in the manifest or on the server, adds it and every\n\
repository listed in the aosp.dependencies files to .repo/local_manifests/roomservice.xml\n\
and syncs the ones missing from the tree. Then fetch-public-sources places the prebuilt files\n\
of the public sources that the device tree and the vendor tree of <device> declare, also when\n\
every repository was in the tree already.\n\
--dry-run prints what would be added and changes nothing. --if-tracked does nothing for a\n\
device whose tree the manifest does not list, such as a device of AOSP, which lunch runs.";

struct FetchRequest {
    device: DeviceName,
    dry_run: bool,
    if_tracked: bool,
}

impl FetchRequest {
    fn from_arguments(arguments: impl Iterator<Item = String>) -> Option<Self> {
        let mut device = None;
        let mut dry_run = false;
        let mut if_tracked = false;
        for argument in arguments {
            match argument.as_str() {
                "--dry-run" => dry_run = true,
                "--if-tracked" => if_tracked = true,
                option if option.starts_with('-') => return None,
                _ if device.is_none() => device = Some(DeviceName::new(argument)?),
                _ => return None,
            }
        }
        Some(Self {
            device: device?,
            dry_run,
            if_tracked,
        })
    }
}

/// The label in front of an output line, coloured with an SGR code of ECMA-48 (section
/// 8.3.117) when the line goes to a terminal.
#[derive(Clone, Copy)]
enum Label {
    Present,
    Add,
    Error,
}

impl Label {
    fn paint(self, terminal: bool) -> String {
        let (text, colour) = match self {
            Self::Present => ("present", 32),
            Self::Add => ("add    ", 33),
            Self::Error => ("error:", 31),
        };
        if terminal {
            format!("\x1b[1;{colour}m{text}\x1b[0m")
        } else {
            text.to_owned()
        }
    }
}

fn main() -> ExitCode {
    let Some(request) = FetchRequest::from_arguments(env::args().skip(1)) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match fetch_device(&request) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{} {error}", Label::Error.paint(io::stderr().is_terminal()));
            ExitCode::FAILURE
        }
    }
}

fn fetch_device(request: &FetchRequest) -> Result<(), FetchError> {
    let top = env::var_os("TOP")
        .filter(|top| !top.is_empty())
        .map(PathBuf::from)
        .ok_or(FetchError::TopNotSet)?;
    let manifest = ManifestSummary::parse(&repo::manifest(&top)?)?;
    let tracked = device::find_tracked(&manifest.projects, &request.device);
    if tracked.is_empty() && request.if_tracked {
        return Ok(());
    }
    let (server_remote, fetch_url) = manifest
        .remote_of(SERVER_PROJECT_PATH)
        .ok_or(FetchError::ServerProjectMissing)?;
    let forgejo = Forgejo::new(fetch_url)?;

    let device = match tracked[..] {
        [tracked] => tracked.clone(),
        [] => find_device_on_server(&forgejo, &request.device, &server_remote)?,
        ref several => {
            return Err(FetchError::SeveralTrackedDevices {
                device: request.device.to_string(),
                paths: several.iter().map(|project| project.path.clone()).collect(),
            });
        }
    };
    let reader = DependencyReader {
        top: &top,
        manifest: &manifest,
        server_remote: &server_remote,
        forgejo: &forgejo,
    };
    let device_tree = device.path.clone();
    let mut walk = DependencyWalk::new(&server_remote, &manifest.projects);
    walk.add_project(device);
    let mut added = Vec::new();
    loop {
        let round = walk
            .walk(|project| reader.read(project))
            .map_err(|error| error.after_additions(&added))?;
        print_round(&round);
        let to_sync: Vec<TreePath> = round
            .to_add
            .iter()
            .chain(
                round
                    .present
                    .iter()
                    .filter(|project| !is_checked_out(&top, &project.path)),
            )
            .map(|project| project.path.clone())
            .collect();
        if to_sync.is_empty() {
            println!(
                "{} and every repository it depends on are in the tree.",
                request.device
            );
            if request.dry_run {
                return Ok(());
            }
            let trees = public_sources::declaring_trees(&top, &device_tree);
            return public_sources::place(&top, trees)
                .map_err(|error| FetchError::from(error).after_additions(&added));
        }
        if request.dry_run {
            print_dry_run(&round, &to_sync);
            return Ok(());
        }
        if !round.to_add.is_empty() {
            manifest::add_to_local_manifest(&top, &round.to_add)
                .map_err(|error| FetchError::from(error).after_additions(&added))?;
            println!(
                "Added {} projects to {LOCAL_MANIFEST_DIRECTORY}/{LOCAL_MANIFEST_NAME}",
                round.to_add.len()
            );
            added.extend(round.to_add.into_iter().map(|project| project.path));
        }
        println!("Syncing {}", joined(&to_sync, " "));
        repo::sync(&top, to_sync)
            .map_err(|error| FetchError::from(error).after_additions(&added))?;
        for project in round.read_after_sync {
            read_checkout_dependencies(&top, &project)
                .and_then(|dependencies| Ok(walk.add_dependencies(&project.path, dependencies)?))
                .map_err(|error| error.after_additions(&added))?;
        }
    }
}

fn find_device_on_server(
    forgejo: &Forgejo,
    device: &DeviceName,
    server_remote: &ServerRemote,
) -> Result<Project, FetchError> {
    let pattern = device::repository_pattern(device);
    let location = forgejo.location();
    println!(
        "Looking for {pattern} on {location}, branch {}",
        server_remote.branch
    );
    let names = forgejo.list_repository_names()?;
    let mut found = device::find_on_server(&names, device, server_remote);
    if found.len() > 1 {
        return Err(FetchError::SeveralDevicesOnServer {
            device: device.to_string(),
            names: found.into_iter().map(|project| project.name).collect(),
            location,
        });
    }
    let project = found.pop().ok_or(FetchError::DeviceNotFound {
        pattern,
        location,
        access: forgejo.access(),
    })?;
    println!("Found {}", project.name);
    Ok(project)
}

/// Reads dependency files from the checkout, or from the server before the sync.
struct DependencyReader<'a> {
    top: &'a Path,
    manifest: &'a ManifestSummary,
    server_remote: &'a ServerRemote,
    forgejo: &'a Forgejo,
}

impl DependencyReader<'_> {
    /// Returns `None` for a project that is not checked out and not on the server, whose file
    /// can be read only after its sync. Fails on a project that repo could not sync.
    fn read(&self, project: &Project) -> Result<Option<Vec<Dependency>>, FetchError> {
        if !self.manifest.has_remote(&project.remote) {
            return Err(dependency_error(project, DependencyFailure::UnknownRemote));
        }
        if is_checked_out(self.top, &project.path) {
            return read_checkout_dependencies(self.top, project).map(Some);
        }
        if project.remote != self.server_remote.name {
            return Ok(None);
        }
        let location = self.forgejo.location();
        match self.forgejo.find_branch(&project.name, &project.revision)? {
            BranchLookup::Found => {}
            BranchLookup::BranchMissing => {
                return Err(dependency_error(
                    project,
                    DependencyFailure::BranchMissing { location },
                ));
            }
            BranchLookup::RepositoryMissing => {
                return Err(dependency_error(
                    project,
                    DependencyFailure::NotOnServer {
                        location,
                        access: self.forgejo.access(),
                    },
                ));
            }
        }
        let Some(text) =
            self.forgejo
                .read_file(&project.name, &project.revision, DEPENDENCY_FILE)?
        else {
            return Ok(Some(Vec::new()));
        };
        walk::parse_dependencies(&text).map(Some).map_err(|source| {
            dependency_error(
                project,
                DependencyFailure::ParseServerFile { location, source },
            )
        })
    }
}

fn is_checked_out(top: &Path, path: &TreePath) -> bool {
    top.join(path).join(".git").exists()
}

fn read_checkout_dependencies(
    top: &Path,
    project: &Project,
) -> Result<Vec<Dependency>, FetchError> {
    if !is_checked_out(top, &project.path) {
        return Err(dependency_error(
            project,
            DependencyFailure::NotCheckedOutAfterSync,
        ));
    }
    let file = top.join(&project.path).join(DEPENDENCY_FILE);
    match fs::read_to_string(&file) {
        Ok(text) => walk::parse_dependencies(&text).map_err(|source| {
            dependency_error(
                project,
                DependencyFailure::ParseCheckoutFile { file, source },
            )
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(source) => Err(dependency_error(
            project,
            DependencyFailure::ReadCheckoutFile { file, source },
        )),
    }
}

fn dependency_error(project: &Project, failure: DependencyFailure) -> FetchError {
    FetchError::Dependency(DependencyError {
        project: Box::new(project.clone()),
        failure,
    })
}

fn print_round(round: &WalkRound) {
    let terminal = io::stdout().is_terminal();
    for project in &round.present {
        println!(
            "  {}  {}  ({})",
            Label::Present.paint(terminal),
            project.path,
            project.name
        );
    }
    for project in &round.to_add {
        println!(
            "  {}  {}  ({} from {}, {})",
            Label::Add.paint(terminal),
            project.path,
            project.name,
            project.remote,
            project.revision
        );
    }
}

fn print_dry_run(round: &WalkRound, to_sync: &[TreePath]) {
    println!(
        "Dry run: {} projects would be added to {LOCAL_MANIFEST_DIRECTORY}/{LOCAL_MANIFEST_NAME}, \
         and {} would be synced. Nothing was changed.",
        round.to_add.len(),
        joined(to_sync, " ")
    );
    if !round.read_after_sync.is_empty() {
        let paths: Vec<TreePath> = round
            .read_after_sync
            .iter()
            .map(|project| project.path.clone())
            .collect();
        println!(
            "The {DEPENDENCY_FILE} files of {} can be read only after their sync.",
            joined(&paths, " ")
        );
    }
}
