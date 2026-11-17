# SPDX-FileCopyrightText: The halogenOS Project
# SPDX-License-Identifier: Apache-2.0
# dist-package of build/dist-package, which writes the dist package of a signed build.
{
  lib,
  rustPlatform,
  clippy,
  src,
}:

rustPlatform.buildRustPackage {
  pname = "dist-package";
  version = (lib.importTOML (src + "/Cargo.toml")).workspace.package.version;
  inherit src;

  cargoLock = {
    lockFile = src + "/Cargo.lock";
    # A git dependency is locked to its commit in Cargo.lock, which is enough to fetch it.
    allowBuiltinFetchGit = true;
  };
  cargoBuildFlags = [
    "-p"
    "dist-package"
  ];

  # The lints of the workspace deny every clippy warning, so the build fails on one.
  nativeCheckInputs = [ clippy ];
  preCheck = ''
    cargo clippy --offline --all-targets -- -D warnings
  '';

  meta.mainProgram = "dist-package";
}
