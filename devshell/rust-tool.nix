# SPDX-FileCopyrightText: The halogenOS Project
# SPDX-License-Identifier: Apache-2.0
# A Rust tool of external/xos, built from the crate in the directory called `name`. The crates of
# external/xos in `pathDependencies` are the directories of its path dependencies.
{
  lib,
  rustPlatform,
  clippy,
  name,
  pathDependencies ? [ ],
}:

let
  top = ../.;
  root = top + "/${name}";
  crateFiles =
    crate:
    let
      dir = top + "/${crate}";
    in
    [
      (dir + "/Cargo.toml")
      (dir + "/Cargo.lock")
      (dir + "/src")
    ];
in
rustPlatform.buildRustPackage {
  pname = name;
  version = (lib.importTOML (root + "/Cargo.toml")).workspace.package.version;

  src = lib.fileset.toSource {
    root = top;
    fileset = lib.fileset.unions (lib.concatMap crateFiles ([ name ] ++ pathDependencies));
  };
  cargoRoot = name;
  buildAndTestSubdir = name;

  cargoLock = {
    lockFile = root + "/Cargo.lock";
    # A git dependency is locked to its commit in Cargo.lock, which is enough to fetch it.
    allowBuiltinFetchGit = true;
  };

  # The lints of the workspace deny every clippy warning, so the build fails on one.
  nativeCheckInputs = [ clippy ];
  preCheck = ''
    (cd ${name} && cargo clippy --offline --all-targets -- -D warnings)
  '';

  meta.mainProgram = name;
}
