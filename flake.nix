{
  description = "Orion-Studio: open-source digital audio workstation in Rust";

  inputs = {
    # Orion-Studio needs edition 2024 and rustc ≥ 1.95, so the flake tracks unstable. Consumers can
    # retarget it with `inputs.orion-studio.inputs.nixpkgs.follows = "nixpkgs";`, but only to a nixpkgs
    # whose rustc is 1.95 or newer: cargo refuses to build with an older one.
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  };

  outputs =
    {
      self,
      nixpkgs,
    }:
    let
      inherit (nixpkgs) lib;

      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];

      # The AppStream metadata carries a release date. The flake source's own commit date is
      # reproducible, unlike "now"; a tarball or dirty tree without one falls back to the epoch.
      buildDate =
        let
          d = self.lastModifiedDate or "";
        in
        if builtins.stringLength d >= 8 then
          "${builtins.substring 0 4 d}-${builtins.substring 4 2 d}-${builtins.substring 6 2 d}"
        else
          "1970-01-01";

      packageArgs = {
        inherit buildDate;
      };

      forAllSystems = f: lib.genAttrs systems (system: f (import nixpkgs { inherit system; }) system);
    in
    {
      packages = forAllSystems (
        pkgs: _:
        let
          orion-studio = pkgs.callPackage ./nix/package.nix packageArgs;
        in
        {
          inherit orion-studio;
          default = orion-studio;
        }
      );

      # `nixpkgs.overlays = [ inputs.orion-studio.overlays.default ]` → `pkgs.orion-studio` everywhere.
      # It builds with that nixpkgs' rustc, not this flake's input, so that rustc must be 1.95 or newer.
      overlays.default = final: _prev: {
        orion-studio = final.callPackage ./nix/package.nix packageArgs;
      };

      apps = forAllSystems (
        _: system: {
          default = {
            type = "app";
            program = lib.getExe self.packages.${system}.orion-studio;
            meta.description = self.packages.${system}.orion-studio.meta.description;
          };
        }
      );

      devShells = forAllSystems (
        pkgs: system:
        let
          orion-studio = self.packages.${system}.orion-studio;
        in
        {
          default = pkgs.mkShell ({
            # The package's own native inputs, so `cargo build` in the shell needs no extra setup.
            inputsFrom = [ orion-studio ];
            packages = with pkgs; [
              cargo
              rustc
              clippy
              rustfmt
              rust-analyzer
            ];
            # `cargo run` dlopens the Vulkan loader, libwayland and libxkbcommon like the packaged binary.
            LD_LIBRARY_PATH = lib.makeLibraryPath orion-studio.passthru.runtimeLibs;
            RUST_BACKTRACE = "1";
          });
        }
      );

      checks = forAllSystems (
        pkgs: system: {
          orion-studio = self.packages.${system}.orion-studio;

          # `nix fmt` formats the tree; this keeps the Nix files formatted.
          formatting = pkgs.runCommand "orion-nix-formatting" { nativeBuildInputs = [ pkgs.nixfmt ]; } ''
            nixfmt --check ${./flake.nix} ${./nix}
            touch $out
          '';
        }
      );

      # `nix fmt` formats the whole tree (treefmt-based, nixfmt for *.nix); explicit paths also work.
      formatter = forAllSystems (pkgs: _: pkgs.nixfmt-tree);
    };
}
