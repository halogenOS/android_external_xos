// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! Adds the tree of a device and every repository it depends on to the local manifest of a
//! repo checkout, and syncs them.

#![forbid(unsafe_code)]

mod device;
mod error;
mod manifest;
mod product;
mod public_sources;
mod repo;
mod server;
mod walk;

use std::env;
use std::fmt;
use std::fs::File;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use error::{DependencyError, DependencyFailure, FetchError, RunAgain, joined};
use manifest::{LOCAL_MANIFEST_DIRECTORY, LOCAL_MANIFEST_NAME, ManifestSummary};
use product::ProductMakefile;
use repo_checkout::{DEPENDENCY_FILE, Dependency, DeviceName, PathOutsideTree, TreePath};
use server::{BranchLookup, Forgejo};
use walk::{DependencyWalk, Project, ServerRemote, WalkRound};

/// The manifest project whose remote fetches from the server that has the device trees.
const SERVER_PROJECT_PATH: &str = "external/xos";

const PRODUCT_DEPENDENCIES_IN_TREE: &str = "The device trees and vendor trees used by the \
                                            product, and every repository they depend on, are in \
                                            the tree.";

/// Exit status of `--fetch-product-dependencies` after it synced repositories, which lunch reads
/// as the request to run it again with the makefiles of the product read anew.
const PRODUCT_DEPENDENCIES_SYNCED_STATUS: u8 = 3;

const PRODUCT_DEPENDENCIES_SYNCED: &str = "The synced repositories can add makefiles to the \
                                           product, so lunch reads PRODUCT_ALL_MAKEFILES again \
                                           and runs fetch-device with them once more.";

enum Request {
    Fetch(FetchRequest),
    FetchProductDependencies(Vec<ProductMakefile>),
}

/// Why the arguments are no request.
#[derive(Debug)]
enum ArgumentError {
    /// They have neither form of the usage text.
    Usage,
    /// A makefile of the product is not below the top of the tree.
    MakefileOutsideTree(PathOutsideTree),
    /// `--fetch-product-dependencies` names no makefile.
    NoMakefile,
}

impl fmt::Display for ArgumentError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Usage => write!(
                formatter,
                "Usage: fetch-device [--dry-run] <device>\n       \
fetch-device --fetch-product-dependencies <makefile>...\n\n\
Finds the device tree of <device> in the manifest or on the server, adds it and every\n\
repository listed in the aosp.dependencies files to .repo/local_manifests/roomservice.xml\n\
and syncs the ones missing from the tree. --dry-run prints what would be added and changes\n\
nothing.\n\
--fetch-product-dependencies does the same for the device trees and vendor trees with the\n\
makefiles, each device/<maker>/<device> and vendor/<maker>/<device> project that contains one\n\
of them, and then has fetch-public-sources place the prebuilt files for the public sources\n\
that these trees declare. When every repository that their aosp.dependencies files list is\n\
checked out, it runs only repo manifest and sends no server request. lunch runs it with the\n\
product makefile and every makefile it inherits. When it synced a repository, it places\n\
nothing and exits with status {PRODUCT_DEPENDENCIES_SYNCED_STATUS}, and lunch reads these makefiles again and runs it once\n\
more, since the synced repositories can add makefiles to the product."
            ),
            Self::MakefileOutsideTree(PathOutsideTree(path)) => write!(
                formatter,
                "The makefile {path} is not below the top of the source tree. Pass each makefile \
                 with its path from the top, as lunch does."
            ),
            Self::NoMakefile => write!(
                formatter,
                "--fetch-product-dependencies has no makefile. lunch passes \
                 PRODUCT_ALL_MAKEFILES, the product makefile and every makefile it inherits. Check \
                 that get_build_var PRODUCT_ALL_MAKEFILES prints them for the product, which \
                 needs build/make of this source tree."
            ),
        }
    }
}

impl std::error::Error for ArgumentError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Usage | Self::NoMakefile => None,
            Self::MakefileOutsideTree(error) => Some(error),
        }
    }
}

impl Request {
    fn from_arguments(arguments: impl Iterator<Item = String>) -> Result<Self, ArgumentError> {
        let mut arguments = arguments.peekable();
        if arguments
            .next_if_eq("--fetch-product-dependencies")
            .is_some()
        {
            let makefiles: Vec<ProductMakefile> = arguments
                .map(ProductMakefile::new)
                .collect::<Result<_, _>>()
                .map_err(ArgumentError::MakefileOutsideTree)?;
            if makefiles.is_empty() {
                return Err(ArgumentError::NoMakefile);
            }
            return Ok(Self::FetchProductDependencies(makefiles));
        }
        FetchRequest::from_arguments(arguments)
            .map(Self::Fetch)
            .ok_or(ArgumentError::Usage)
    }
}

struct FetchRequest {
    device: DeviceName,
    mode: SyncMode,
}

impl FetchRequest {
    fn from_arguments(arguments: impl Iterator<Item = String>) -> Option<Self> {
        let mut device = None;
        let mut mode = SyncMode::Sync;
        for argument in arguments {
            match argument.as_str() {
                "--dry-run" => mode = SyncMode::DryRun,
                option if option.starts_with('-') => return None,
                _ if device.is_none() => device = Some(DeviceName::new(argument)?),
                _ => return None,
            }
        }
        Some(Self {
            device: device?,
            mode,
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
    let (result, run_again) = match Request::from_arguments(env::args().skip(1)) {
        Err(error @ ArgumentError::Usage) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
        Err(error @ (ArgumentError::MakefileOutsideTree(_) | ArgumentError::NoMakefile)) => {
            return report_error(&error);
        }
        Ok(Request::Fetch(request)) => (
            fetch_device(&request).map(|()| ExitCode::SUCCESS),
            RunAgain::FetchDevice,
        ),
        Ok(Request::FetchProductDependencies(makefiles)) => {
            (fetch_product_dependencies(&makefiles), RunAgain::Lunch)
        }
    };
    match result {
        Ok(status) => status,
        Err(error) => report_error(&error.report(run_again)),
    }
}

fn report_error(error: &dyn fmt::Display) -> ExitCode {
    eprintln!("{} {error}", Label::Error.paint(io::stderr().is_terminal()));
    ExitCode::FAILURE
}

fn tree_top() -> Result<PathBuf, FetchError> {
    env::var_os("TOP")
        .filter(|top| !top.is_empty())
        .map(PathBuf::from)
        .ok_or(FetchError::TopNotSet)
}

fn fetch_product_dependencies(makefiles: &[ProductMakefile]) -> Result<ExitCode, FetchError> {
    let top = tree_top()?;
    let reader = DependencyReader::open(top.clone())?;
    let trees = product::product_trees(&reader.manifest.projects, makefiles);
    let mut walk = reader.walk();
    for tree in &trees {
        walk.add_project(tree.clone());
    }
    let outcome = add_and_sync(&reader, walk, SyncMode::Sync)?;
    drop(reader);
    match outcome {
        SyncOutcome::InTree => {
            println!("{PRODUCT_DEPENDENCIES_IN_TREE}");
            let tree_paths = trees.into_iter().map(|tree| tree.path).collect();
            public_sources::place(&top, &tree_paths)?;
            Ok(ExitCode::SUCCESS)
        }
        SyncOutcome::Synced => {
            println!("{PRODUCT_DEPENDENCIES_SYNCED}");
            Ok(ExitCode::from(PRODUCT_DEPENDENCIES_SYNCED_STATUS))
        }
        SyncOutcome::DryRunPrinted => unreachable!("the product form makes no dry run"),
    }
}

fn fetch_device(request: &FetchRequest) -> Result<(), FetchError> {
    let reader = DependencyReader::open(tree_top()?)?;
    let tracked = device::find_tracked(&reader.manifest.projects, &request.device);
    let device = match tracked[..] {
        [tracked] => tracked.clone(),
        [] => find_device_on_server(&reader.forgejo, &request.device, &reader.server_remote)?,
        ref several => {
            return Err(FetchError::SeveralTrackedDevices {
                device: request.device.to_string(),
                paths: several.iter().map(|project| project.path.clone()).collect(),
            });
        }
    };
    let mut walk = reader.walk();
    walk.add_project(device);
    match add_and_sync(&reader, walk, request.mode)? {
        SyncOutcome::InTree | SyncOutcome::Synced => println!(
            "{} and every repository it depends on are in the tree.",
            request.device
        ),
        SyncOutcome::DryRunPrinted => {}
    }
    Ok(())
}

/// Whether [`add_and_sync`] changes the tree, or prints what its first sync would do.
#[derive(Clone, Copy)]
enum SyncMode {
    Sync,
    DryRun,
}

/// What [`add_and_sync`] found and did.
enum SyncOutcome {
    /// Every reached project was in the tree before.
    InTree,
    /// The reached projects that were missing are synced, and every reached project is in the
    /// tree.
    Synced,
    /// The dry run printed what the first sync would do and changed nothing.
    DryRunPrinted,
}

/// Adds the projects that the walk reaches and no manifest has to the local manifest, and syncs
/// them with the reached projects that are not checked out, until every reached project is in
/// the tree. In [`SyncMode::DryRun`], prints what the first sync would do instead.
fn add_and_sync(
    reader: &DependencyReader,
    mut walk: DependencyWalk<'_>,
    mode: SyncMode,
) -> Result<SyncOutcome, FetchError> {
    let top = &reader.top;
    let mut added = Vec::new();
    let mut outcome = SyncOutcome::InTree;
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
                    .filter(|project| !is_checked_out(top, &project.path)),
            )
            .map(|project| project.path.clone())
            .collect();
        if to_sync.is_empty() {
            return Ok(outcome);
        }
        if let SyncMode::DryRun = mode {
            print_dry_run(&round, &to_sync);
            return Ok(SyncOutcome::DryRunPrinted);
        }
        if !round.to_add.is_empty() {
            manifest::add_to_local_manifest(top, &round.to_add)
                .map_err(|error| FetchError::from(error).after_additions(&added))?;
            println!(
                "Added {} projects to {LOCAL_MANIFEST_DIRECTORY}/{LOCAL_MANIFEST_NAME}",
                round.to_add.len()
            );
            added.extend(round.to_add.into_iter().map(|project| project.path));
        }
        println!("Syncing {}", joined(&to_sync, " "));
        repo::sync(top, to_sync)
            .map_err(|error| FetchError::from(error).after_additions(&added))?;
        outcome = SyncOutcome::Synced;
        for project in round.read_after_sync {
            read_checkout_dependencies(top, &project)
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
struct DependencyReader {
    top: PathBuf,
    manifest: ManifestSummary,
    server_remote: ServerRemote,
    forgejo: Forgejo,
    /// Held while the reader lives, so that no other run changes the local manifests between the
    /// reading of the manifest and the end of the sync.
    _local_manifest_lock: Option<File>,
}

impl DependencyReader {
    /// Locks the local manifests of the checkout at `top`, reads its manifest and sets up the
    /// client for the server that the remote of its project at [`SERVER_PROJECT_PATH`] fetches
    /// from.
    fn open(top: PathBuf) -> Result<Self, FetchError> {
        let local_manifest_lock = manifest::lock_local_manifests(&top)?;
        let manifest = ManifestSummary::parse(&repo::manifest(&top)?)?;
        let (server_remote, fetch_url) = manifest
            .remote_of(SERVER_PROJECT_PATH)
            .ok_or(FetchError::ServerProjectMissing)?;
        let forgejo = Forgejo::new(fetch_url)?;
        Ok(Self {
            top,
            manifest,
            server_remote,
            forgejo,
            _local_manifest_lock: local_manifest_lock,
        })
    }

    /// A walk that takes the projects of the manifest as present.
    fn walk(&self) -> DependencyWalk<'_> {
        DependencyWalk::new(&self.server_remote, &self.manifest.projects)
    }

    /// Returns `None` for a project that is not checked out and not on the server, whose file
    /// can be read only after its sync. Fails on a project that repo could not sync.
    fn read(&self, project: &Project) -> Result<Option<Vec<Dependency>>, FetchError> {
        if !self.manifest.has_remote(&project.remote) {
            return Err(dependency_error(project, DependencyFailure::UnknownRemote));
        }
        if is_checked_out(&self.top, &project.path) {
            return read_checkout_dependencies(&self.top, project).map(Some);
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
        repo_checkout::parse_dependencies(&text)
            .map(Some)
            .map_err(|source| {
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
    repo_checkout::read_dependency_file(&top.join(&project.path))
        .map(Option::unwrap_or_default)
        .map_err(|error| dependency_error(project, DependencyFailure::CheckoutFile(error)))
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
