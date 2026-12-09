# Development shell for building Formant on NixOS (or with Nix on any Linux).
#
#   nix-shell packaging/nix/shell.nix
#   cargo build --release
{ pkgs ? import <nixpkgs> { } }:

let
  # winit, glow and the tray load these at run time with dlopen, so the linker
  # does not record them. They must be on the library path to start the app.
  runtimeLibs = with pkgs; [
    libGL
    libxkbcommon
    wayland
    libx11
    libxcursor
    libxi
    libxrandr
    libxcb
  ];
in
pkgs.mkShell {
  nativeBuildInputs = with pkgs; [
    cargo
    rustc
    clippy
    pkg-config
    # pipewire-sys and libspa-sys make their bindings with bindgen.
    rustPlatform.bindgenHook
  ];
  # alsa-lib: MIDI input (the midir crate).
  buildInputs = [ pkgs.pipewire pkgs.alsa-lib ] ++ runtimeLibs;
  LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath runtimeLibs;
}
