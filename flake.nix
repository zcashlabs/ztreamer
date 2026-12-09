{
  description = "ztreamer — Zcash indexer and CompactTxStreamer";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";

  outputs =
    { nixpkgs, ... }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "x86_64-darwin"
        "aarch64-darwin"
      ];
      eachSystem = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = eachSystem (pkgs: {
        default = pkgs.rustPlatform.buildRustPackage {
          pname = "ztreamerd";
          version = "0.4.1-nu8";
          src = pkgs.lib.cleanSource ./.;
          cargoLock = {
            lockFile = ./Cargo.lock;
            outputHashes = {
              "zakura-1.9.0" = "sha256-uGapHwCpNl+KVfC4VoohXjYgoWn7/rrWYukFAy3AP9I=";
              "zakura-address-7.0.0-alpha.5" = "sha256-5hGug5PEo+w21K3inCrGfYlczIurMwGfmbHgccOTJjU=";
            };
          };
          nativeBuildInputs = with pkgs; [
            protobuf
            pkg-config
            cmake
            rustPlatform.bindgenHook
          ];
          PROTOC = "${pkgs.protobuf}/bin/protoc";
          doCheck = false;
          meta.mainProgram = "ztreamerd";
        };
      });

      devShells = eachSystem (pkgs: {
        default = pkgs.mkShell {
          nativeBuildInputs = with pkgs; [
            rustc
            cargo
            rustfmt
            clippy
            git
            protobuf
            pkg-config
            cmake
            rustPlatform.bindgenHook
          ];
          PROTOC = "${pkgs.protobuf}/bin/protoc";
        };
      });
    };
}
