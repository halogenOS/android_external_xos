# SPDX-FileCopyrightText: The halogenOS Project
# SPDX-License-Identifier: Apache-2.0
# A Rust tool of external/xos, built from the crate in the directory called `name`.
{
  lib,
  rustPlatform,
  clippy,
  name,
}:

let
  root = ../. + "/${name}";
in
rustPlatform.buildRustPackage {
  pname = name;
  version = (lib.importTOML (root + "/Cargo.toml")).workspace.package.version;

  src = lib.fileset.toSource {
    inherit root;
    fileset = lib.fileset.unions [
      (root + "/Cargo.toml")
      (root + "/Cargo.lock")
      (root + "/src")
    ];
  };

  cargoLock = {
    lockFile = root + "/Cargo.lock";
    # A git dependency is locked to its commit in Cargo.lock, which is enough to fetch it.
    allowBuiltinFetchGit = true;
  };

  # The lints of the workspace deny every clippy warning, so the build fails on one.
  nativeCheckInputs = [ clippy ];
  preCheck = ''
    cargo clippy --offline --all-targets -- -D warnings
  '';

  meta.mainProgram = name;
}
