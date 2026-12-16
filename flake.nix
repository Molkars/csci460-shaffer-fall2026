{
  description = "csci460 final: Rust + Python (uv) + just";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs = { self, nixpkgs, rust-overlay, flake-utils }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = import nixpkgs {
          inherit system;
          overlays = [ rust-overlay.overlays.default ];
        };
        rust = pkgs.rust-bin.stable.latest.default.override {
          extensions = [ "rust-src" "rust-analyzer" "clippy" "rustfmt" ];
        };
        python = pkgs.python3;
      in
      {
        devShells.default = pkgs.mkShell {
          packages = [
            rust
            pkgs.just
            pkgs.cargo-nextest
            pkgs.uv
            python
            pkgs.pkg-config
            pkgs.jujutsu
            pkgs.typst
          ];

          # Let uv use the Nix-provided interpreter instead of downloading one.
          UV_PYTHON = "${python}/bin/python";
          UV_PYTHON_DOWNLOADS = "never";

          # Native wheels (numpy etc.) need libstdc++/zlib at runtime.
          LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath [
            pkgs.stdenv.cc.cc.lib
            pkgs.zlib
          ];

          # `cargo build` output (oak-lsp, oakc, ...) is runnable by name.
          shellHook = ''
            export PATH="$PWD/target/debug:$PATH"
          '';

          RUST_SRC_PATH = "${rust}/lib/rustlib/src/rust/library";
        };
      });
}
