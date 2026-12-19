{
  description = "Tuna Desktop: GNOME-style Wayland desktop session in Rust";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAll = f: nixpkgs.lib.genAttrs systems (s: f nixpkgs.legacyPackages.${s});
      # Release tag minus its v; keep in step with _semver in packaging/arch/PKGBUILD.
      semver = "1.0.0-beta.3";
    in
    {
      packages = forAll (pkgs:
        let
          buildInputs = with pkgs; [
            libseat libinput udev libgbm libdrm libxkbcommon pipewire fontconfig
            gtk4 libadwaita libgweather glib pam libx11 libxfixes libxi
            libxkbcommon librsvg gdk-pixbuf libsecret libcanberra
          ];
          nativeBuildInputs = with pkgs; [
            pkg-config rustPlatform.bindgenHook wrapGAppsHook4 glib
          ];
        in
        rec {
          tuna-desktop = pkgs.rustPlatform.buildRustPackage {
            pname = "tuna-desktop";
            version = semver;
            src = self;
            cargoLock.lockFile = ./Cargo.lock;
            inherit buildInputs nativeBuildInputs;
            cargoBuildFlags = [
              "-p" "tuna-compositor" "-p" "tuna-shell-host" "-p" "tuna-shell-gtk"
              "-p" "tuna-wallpaper-svg" "-p" "tuna-x11-frames" "-p" "tuna-greeter"
            ];
            # The workspace suite needs a seat, GPU and session buses.
            doCheck = false;
            TUNA_VERSION = "v${semver}";
            meta = {
              description = "GNOME-style Wayland desktop session in Rust (v1 beta)";
              homepage = "https://github.com/tuna-os/tuna-desktop";
              license = pkgs.lib.licenses.gpl3Plus;
              mainProgram = "tuna-compositor";
              platforms = systems;
            };
          };
          default = tuna-desktop;

          # `nix run .#nested`: Tuna Desktop in a window of the current
          # Wayland/X11 session (same launch as scripts/tuna-nested).
          # The compositor takes the first free wayland-N (wayland-1 inside
          # a wayland-0 desktop), as nested Mutter does; --socket overrides.
          nested = pkgs.writeShellScriptBin "tuna-nested" ''
            exec ${tuna-desktop}/bin/tuna-compositor \
              --shell-bin ${tuna-desktop}/bin/tuna-shell-gtk "$@"
          '';
        });

      apps = forAll (pkgs: {
        default = { type = "app"; program = "${self.packages.${pkgs.system}.nested}/bin/tuna-nested"; };
        nested = { type = "app"; program = "${self.packages.${pkgs.system}.nested}/bin/tuna-nested"; };
      });

      devShells = forAll (pkgs: {
        default = pkgs.mkShell {
          inputsFrom = [ self.packages.${pkgs.system}.tuna-desktop ];
          packages = with pkgs; [ cargo rustc rustfmt clippy rust-analyzer just python3 ];
          LIBCLANG_PATH = "${pkgs.libclang.lib}/lib";
        };
      });
    };
}
