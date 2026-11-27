{
  description = "VoidPanel — драйвер стрим-панели Mad Dog GK150K для Linux";

  inputs.nixpkgs.url = "github:nixos/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAll = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forAll (pkgs: rec {
        voidpanel = pkgs.callPackage ./nix/package.nix { };
        default = voidpanel;
      });

      # Rust берётся из системы; нужен только линкер.
      devShells = forAll (pkgs: {
        default = pkgs.mkShell { nativeBuildInputs = [ pkgs.gcc ]; };
      });

      nixosModules.default = import ./nix/module.nix self;

      overlays.default = final: _: { voidpanel = final.callPackage ./nix/package.nix { }; };
    };
}
