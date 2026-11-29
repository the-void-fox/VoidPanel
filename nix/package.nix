# Пакет VoidPanel: демон, CLI и редактор (`voidpanel gui`).
#
# При сборке системные библиотеки не нужны: hidapi собран с чисто растовым бэкендом,
# шрифты ищутся разбором fonts.conf, D-Bus и Wayland — тоже на Rust. Редактор во время
# работы открывает OpenGL, Wayland и X11 через dlopen — их пути даёт обёртка.
{
  lib,
  rustPlatform,
  makeWrapper,
  copyDesktopItems,
  makeDesktopItem,
  libGL,
  libxkbcommon,
  wayland,
  libX11,
  libXcursor,
  libXi,
  libXrandr,
}:

let
  manifest = (lib.importTOML ../Cargo.toml).package;
  runtimeLibs = [
    libGL
    libxkbcommon
    wayland
    libX11
    libXcursor
    libXi
    libXrandr
  ];
in
rustPlatform.buildRustPackage {
  pname = manifest.name;
  inherit (manifest) version;

  # Только то, что нужно для сборки: правка README или nix-файлов не пересобирает пакет.
  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../src
      # Пример конфига и скрипта — их читают тесты.
      ../config.example.toml
      ../examples
    ];
  };
  cargoLock.lockFile = ../Cargo.lock;

  nativeBuildInputs = [
    makeWrapper
    copyDesktopItems
  ];

  desktopItems = [
    (makeDesktopItem {
      name = "voidpanel";
      exec = "voidpanel gui";
      icon = "voidpanel";
      desktopName = "VoidPanel";
      genericName = "Стрим-панель";
      comment = "Кнопки, тема и сон стрим-панели Mad Dog GK150K";
      categories = [
        "Settings"
        "HardwareSettings"
      ];
    })
  ];

  postInstall = ''
    install -Dm644 ${./voidpanel.svg} $out/share/icons/hicolor/scalable/apps/voidpanel.svg
    wrapProgram $out/bin/voidpanel --prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath runtimeLibs}
  '';

  meta = {
    description = "Драйвер и редактор стрим-панели Mad Dog GK150K (Mirabox HSV293S) для Linux";
    license = lib.licenses.gpl3Plus;
    mainProgram = "voidpanel";
    platforms = lib.platforms.linux;
  };
}
