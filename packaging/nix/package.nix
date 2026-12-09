# Formant as a Nix package.
#
#   pkgs.callPackage ./packaging/nix/package.nix { }
#
# Linux only. On Windows use the MSI or the portable zip.
{
  lib,
  rustPlatform,
  pkg-config,
  pipewire,
  alsa-lib,
  libGL,
  libxkbcommon,
  wayland,
  libx11,
  libxcursor,
  libxi,
  libxrandr,
  libxcb,
  xdg-utils,
  zenity,
  makeWrapper,
}:

let
  # winit and glow load these at run time with dlopen, so the linker does not
  # record them and the binary needs them on its library path.
  runtimeLibs = [
    libGL
    libxkbcommon
    wayland
    libx11
    libxcursor
    libxi
    libxrandr
    libxcb
  ];

  root = ../..;
in
rustPlatform.buildRustPackage {
  pname = "formant";
  version = (lib.importTOML (root + "/Cargo.toml")).workspace.package.version;

  # Only what the build reads: not target/, dist/, docs or the Windows installer.
  src = lib.fileset.toSource {
    inherit root;
    fileset = lib.fileset.unions [
      (root + "/Cargo.toml")
      (root + "/Cargo.lock")
      (root + "/crates")
      (root + "/packaging/linux")
      (root + "/LICENSE")
    ];
  };

  cargoLock.lockFile = root + "/Cargo.lock";

  nativeBuildInputs = [
    pkg-config
    makeWrapper
    # pipewire-sys and libspa-sys make their bindings with bindgen.
    rustPlatform.bindgenHook
  ];
  # alsa-lib: MIDI input (the midir crate).
  buildInputs = [ pipewire alsa-lib ] ++ runtimeLibs;

  # The app only. The examples are development tools.
  cargoBuildFlags = [ "--package" "formant" ];
  # No test needs an audio device, a display or the network.
  cargoTestFlags = [ "--workspace" ];

  postInstall = ''
    install -Dm644 packaging/linux/formant.desktop $out/share/applications/formant.desktop
    install -Dm644 packaging/linux/formant.png $out/share/icons/hicolor/256x256/apps/formant.png
  '';

  # xdg-open opens the links in Setup; zenity shows the few message boxes
  # (rfd runs it, since the desktop portal has no message box).
  postFixup = ''
    wrapProgram $out/bin/formant \
      --prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath runtimeLibs} \
      --suffix PATH : ${lib.makeBinPath [ xdg-utils zenity ]}
  '';

  meta = {
    description = "Real-time vocal processor with a virtual microphone output";
    homepage = "https://github.com/ABowlOfEleven/Formant";
    license = lib.licenses.gpl3Plus;
    mainProgram = "formant";
    platforms = [ "x86_64-linux" ];
  };
}
