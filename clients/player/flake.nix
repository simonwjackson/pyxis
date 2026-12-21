{
  description = "Pyxis native player";
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  outputs = { nixpkgs, ... }: {
    packages = nixpkgs.lib.genAttrs [ "aarch64-linux" "x86_64-linux" ] (system:
      let
        pkgs = nixpkgs.legacyPackages.${system};
        player = pkgs.callPackage ./default.nix { };
      in (pkgs.callPackage ./packaging/portable.nix { inherit player; }) // {
        pyxis-player = player;
        default = player;
      });
  };
}
