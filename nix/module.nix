# NixOS-модуль VoidPanel: пакет, udev-правило и пользовательский сервис в графической сессии.
#
#   services.voidpanel = {
#     enable = true;
#     settings = { … };          # то же, что config.toml, только на Nix
#   };
#
# Конфиг ложится в /etc/xdg/voidpanel/config.toml. Демон сам замечает, что файл
# поменялся, поэтому после пересборки (в том числе от `bash-theme set`) панель
# перерисовывается без перезапуска сервиса.
#
# Редактор (`voidpanel gui`) сохраняет в ~/.config/voidpanel/config.toml: если этот файл
# есть, страницы берутся из него, а оформление — по-прежнему отсюда, пока в редакторе
# не выбрана своя тема.
self:
{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.services.voidpanel;
  toml = pkgs.formats.toml { };
in
{
  options.services.voidpanel = {
    enable = lib.mkEnableOption "VoidPanel — драйвер стрим-панели Mad Dog GK150K";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
      defaultText = lib.literalExpression "voidpanel.packages.\${system}.default";
      description = "Пакет VoidPanel.";
    };

    settings = lib.mkOption {
      inherit (toml) type;
      default = { };
      description = ''
        Конфиг в виде Nix — те же поля, что в config.toml (см. config.example.toml).
        Картинки можно указывать путями Nix: они попадут в /nix/store.
      '';
      example = lib.literalExpression ''
        {
          sleep = { page = "sleep"; after = 300; };
          page.main.key."0" = { text = "Терминал"; command = "ghostty"; };
          page.sleep.span = [ { keys = [ 6 7 8 ]; text = "≽^ •⩊• ^≼"; } ];
          scripts = [ ./cat.rhai ];  # скрипты на Rhai — попадут в /nix/store
        }
      '';
    };

    configFile = lib.mkOption {
      type = lib.types.nullOr lib.types.path;
      default = null;
      description = "Готовый config.toml вместо `settings`.";
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = cfg.configFile != null || cfg.settings ? page;
        message = "services.voidpanel: опиши страницы в settings.page или укажи configFile.";
      }
    ];

    # CLI под рукой: voidpanel page / sleep / wake / reload / preview.
    environment.systemPackages = [ cfg.package ];

    environment.etc."xdg/voidpanel/config.toml".source =
      if cfg.configFile != null then cfg.configFile else toml.generate "voidpanel.toml" cfg.settings;

    # Доступ к панели — залогиненному пользователю. Файл обязан идти раньше 73-seat-late.rules:
    # метку uaccess обрабатывает именно он, а services.udev.extraRules NixOS кладёт в
    # 99-local.rules, где метка уже ни на что не влияет.
    services.udev.packages = [
      (pkgs.writeTextFile {
        name = "voidpanel-udev-rules";
        destination = "/etc/udev/rules.d/70-voidpanel.rules";
        text = ''
          # Mad Dog GK150K (Mirabox HSV293S)
          SUBSYSTEM=="hidraw", ATTRS{idVendor}=="0c00", ATTRS{idProduct}=="1000", TAG+="uaccess"
        '';
      })
    ];

    systemd.user.services.voidpanel = {
      description = "VoidPanel — стрим-панель Mad Dog GK150K";
      wantedBy = [ "graphical-session.target" ];
      partOf = [ "graphical-session.target" ];
      after = [ "graphical-session.target" ];
      # NixOS даёт каждому сервису PATH только из coreutils, grep, sed и systemd —
      # команды с кнопок (ghostty, wpctl, flatpak…) там не найдутся. Ставим обычный
      # PATH пользователя NixOS, как в сессии. %h — домашний каталог, %u — имя.
      environment.PATH = lib.mkForce (
        lib.concatStringsSep ":" [
          "/run/wrappers/bin"
          "%h/.local/share/flatpak/exports/bin"
          "/var/lib/flatpak/exports/bin"
          "%h/.nix-profile/bin"
          "/nix/profile/bin"
          "%h/.local/state/nix/profile/bin"
          "/etc/profiles/per-user/%u/bin"
          "/nix/var/nix/profiles/default/bin"
          "/run/current-system/sw/bin"
        ]
      );
      serviceConfig = {
        # Без --config: демон сам выбирает свой файл или этот системный и следит за обоими.
        ExecStart = "${lib.getExe cfg.package} run";
        ExecReload = "${lib.getExe cfg.package} reload";
        Restart = "on-failure";
        RestartSec = 3;
        # Программы, запущенные с кнопок, — в группе процессов сервиса. Без этого
        # перезапуск сервиса (например, после пересборки) закрыл бы и их.
        KillMode = "process";
      };
    };
  };
}
