# Dev-окружение VoidPanel: `nix-shell`.
# hidapi собран с чисто растовым бэкендом (linux-native-basic-udev),
# поэтому libudev/pkg-config не нужны — линкер и библиотеки, которые
# редактор (egui/winit) открывает во время работы.
{ pkgs ? import <nixpkgs> { } }:

let
  runtimeLibs = with pkgs; [
    wayland
    libxkbcommon
    libGL
    # X11 (Xorg / XWayland):
    libX11
    libXcursor
    libXi
    libXrandr
  ];
in
pkgs.mkShell {
  nativeBuildInputs = with pkgs; [
    gcc # линкер `cc` для rustc
  ];

  # Драйверы GPU на NixOS живут в /run/opengl-driver.
  shellHook = ''
    export LD_LIBRARY_PATH="/run/opengl-driver/lib:${pkgs.lib.makeLibraryPath runtimeLibs}:$LD_LIBRARY_PATH"
  '';
}
