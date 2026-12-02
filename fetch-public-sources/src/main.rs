// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! Places the prebuilt files that the Android.bp files of some directories declare as found in
//! public sources into the tree, as Soong expects them: the files of the default public source of
//! a package at their paths in the package, and every file with its own declaration at its path,
//! with the fixups that the declaration lists made on it and our edit applied where the
//! declaration names a delta file. Every download is checked against its declaration and cached
//! in `.cache` at the top of the tree.

#![forbid(unsafe_code)]

mod cache;
mod cached_part;
mod command;
mod declarations;
mod digest;
mod error;
mod fixups;
mod git;
mod image_archive;
mod ota_package;
mod placement;
mod progress;
mod public_copies;

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use cache::Cache;
use declarations::Declarations;
use error::FetchError;
use placement::{TrackedFiles, place_declared_files, place_package_files, write_deltas};

const USAGE: &str = "Usage: fetch-public-sources place <dir>...\n       \
fetch-public-sources write-deltas <dir>...\n\n\
place fetches the files of the public sources that the Android.bp files in <dir> and below\n\
declare, checks each against its declaration and writes it into the tree, with the declared\n\
fixups made on it and our edit applied where a declaration names a delta file. Files that git\n\
tracks are left as they are, and files already in place are found before anything is fetched:\n\
an unchanged copy by its declared SHA-256, a file of a default source by its git object id.\n\
write-deltas writes each declared delta file: our edit that makes\n\
the file in the tree from its public copy with the declared fixups made on it.\n\n\
Both run inside a tree that repo manages and keep the downloads in\n\
.cache/fetch-public-sources at the top of the tree.";

/// What the tool does with the declarations.
enum Action {
    Place,
    WriteDeltas,
}

struct Request {
    action: Action,
    dirs: Vec<PathBuf>,
}

impl Request {
    fn from_arguments(mut arguments: impl Iterator<Item = String>) -> Option<Self> {
        let action = match arguments.next()?.as_str() {
            "place" => Action::Place,
            "write-deltas" => Action::WriteDeltas,
            _ => return None,
        };
        let dirs: Vec<PathBuf> = arguments.map(PathBuf::from).collect();
        (!dirs.is_empty()).then_some(Self { action, dirs })
    }
}

fn main() -> ExitCode {
    let Some(request) = Request::from_arguments(env::args().skip(1)) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match run(&request) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(request: &Request) -> Result<(), FetchError> {
    let cache = Cache::of_tree()?;
    let declarations = Declarations::read(&request.dirs)?;
    match request.action {
        Action::Place => {
            let mut tracked = TrackedFiles::default();
            for package in &declarations.packages {
                place_package_files(&cache, &declarations, package, &mut tracked)?;
            }
            place_declared_files(&cache, &declarations, &mut tracked)
        }
        Action::WriteDeltas => write_deltas(&cache, &declarations),
    }
}
