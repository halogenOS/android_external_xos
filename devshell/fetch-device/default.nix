# SPDX-FileCopyrightText: The halogenOS Project
# SPDX-License-Identifier: Apache-2.0
{
  lib,
  rustPlatform,
  clippy,
}:

let
  root = ../../fetch-device;
in
rustPlatform.buildRustPackage {
  pname = "fetch-device";
  version = (lib.importTOML (root + "/Cargo.toml")).workspace.package.version;

  src = lib.fileset.toSource {
    inherit root;
    fileset = lib.fileset.unions [
      (root + "/Cargo.toml")
      (root + "/Cargo.lock")
      (root + "/src")
    ];
  };

  cargoLock.lockFile = root + "/Cargo.lock";

  # The lints of the workspace deny every clippy warning, so the build fails on one.
  nativeCheckInputs = [ clippy ];
  preCheck = ''
    cargo clippy --offline --all-targets -- -D warnings
  '';

  meta.mainProgram = "fetch-device";
}
