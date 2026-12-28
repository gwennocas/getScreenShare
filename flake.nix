{
  description = "getScreenShare: compartilhamento de tela em tempo real (cliente Linux nativo, experimental)";

  inputs.nixpkgs.url = "https://channels.nixos.org/nixos-unstable/nixexprs.tar.xz";

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAll = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forAll (pkgs: rec {
        getscreenshare = pkgs.callPackage ./nix/package.nix { };
        default = getscreenshare;
      });

      devShells = forAll (pkgs: {
        default = pkgs.callPackage ./nix/shell.nix {
          getscreenshare = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
        };
      });
    };
}
