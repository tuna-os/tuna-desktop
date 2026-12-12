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
            gtk4 gtk4-layer-shell libadwaita libgweather glib pam libx11 libxfixes
            libxi libxcursor librsvg gdk-pixbuf libsecret libcanberra
            gsettings-desktop-schemas adwaita-icon-theme libglvnd mesa
          ];
          nativeBuildInputs = with pkgs; [
            pkg-config rustPlatform.bindgenHook wrapGAppsHook4 glib
          ];
          runtimeLibs = with pkgs; [
            libglvnd mesa libxkbcommon wayland libx11 libxcursor libxi libwacom
            librsvg libsecret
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
              "-p" "tuna-extension-ports" "-p" "tuna-identityd"
            ];
            # The workspace suite needs a seat, GPU and session buses.
            doCheck = false;
            doInstallCheck = pkgs.stdenv.buildPlatform.canExecute pkgs.stdenv.hostPlatform;
            TUNA_VERSION = "v${semver}";

            postInstall = ''
              mkdir -p "$out/libexec/tuna-extensions"
              for port in "$out"/bin/tuna-ext-*; do
                [ -e "$port" ] || continue
                mv "$port" "$out/libexec/tuna-extensions/"
              done
              for manifest in share/tuna/extensions/*.toml; do
                [ -e "$manifest" ] || continue
                install -Dm0644 "$manifest" "$out/share/tuna/extensions/$(basename "$manifest")"
              done
              for schema in share/tuna/extensions/schemas/*.gschema.xml; do
                [ -e "$schema" ] || continue
                install -Dm0644 "$schema" "$out/share/tuna/extensions/schemas/$(basename "$schema")"
              done
              if [ -d "$out/share/tuna/extensions/schemas" ]; then
                glib-compile-schemas --strict "$out/share/tuna/extensions/schemas"
              fi
              mkdir -p "$out/share/tuna/extensions/icons"
              cp -a share/tuna/extensions/icons/. "$out/share/tuna/extensions/icons/"
              install -Dm0644 share/applications/org.tuna.Extensions.desktop \
                "$out/share/applications/org.tuna.Extensions.desktop"
              install -Dm0644 share/wayland-sessions/tuna.desktop \
                "$out/share/wayland-sessions/tuna.desktop"
              install -Dm0644 share/systemd/user/tuna-session.target \
                "$out/share/systemd/user/tuna-session.target"
              install -Dm0644 share/systemd/user/tuna-greeter.service \
                "$out/share/systemd/user/tuna-greeter.service"
              install -Dm0644 share/greeter/gnome-login.session.conf \
                "$out/share/tuna-desktop/greeter/gnome-login.session.conf"
              install -Dm0644 share/systemd/user/tuna-initial-setup.service \
                "$out/share/systemd/user/tuna-initial-setup.service"
              install -Dm0644 share/initial-setup/gnome-initial-setup.conf \
                "$out/share/tuna-desktop/initial-setup/gnome-initial-setup.conf"
              install -Dm0644 share/systemd/user/tuna-identityd.service \
                "$out/share/systemd/user/tuna-identityd.service"
              install -Dm0644 share/dbus-1/services/org.tunaos.Identity1.service \
                "$out/share/dbus-1/services/org.tunaos.Identity1.service"
              install -Dm0644 share/dbus-1/services/org.kde.StatusNotifierWatcher.service \
                "$out/share/dbus-1/services/org.kde.StatusNotifierWatcher.service"
              install -Dm0644 share/xdg-desktop-portal/portals/tuna.portal \
                "$out/share/xdg-desktop-portal/portals/tuna.portal"
              install -Dm0644 packaging/marlin/tuna-portals.conf \
                "$out/share/xdg-desktop-portal/tuna-portals.conf"
              install -Dm0644 share/glib-2.0/schemas/org.tuna.shell.gschema.xml \
                "$out/share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
              install -Dm0644 share/gnome-control-center/keybindings/50-tuna-shell.xml \
                "$out/share/gnome-control-center/keybindings/50-tuna-shell.xml"
              install -Dm0755 packaging/marlin/tuna-geoclue-agent-policy \
                "$out/libexec/tuna-geoclue-agent-policy"
              mkdir -p "$out/share/tuna-desktop/icons"
              cp -a share/tuna-desktop/icons/. "$out/share/tuna-desktop/icons/"
              install -Dm0644 docs/nested-session.md \
                "$out/share/doc/tuna-desktop/nested-session.md"
            '';

            preFixup = ''
              gappsWrapperArgs+=(
                --suffix LD_LIBRARY_PATH : "${pkgs.lib.makeLibraryPath runtimeLibs}"
              )
            '';

            installCheckPhase = ''
              runHook preInstallCheck
              for bin in tuna-compositor tuna-session tuna-shell-host tuna-shell-gtk tuna-ibus-bridge tuna-wallpaper-svg tuna-x11-frames tuna-greeter tuna-identityd; do
                reported=$("$out/bin/$bin" --version | awk '{print $NF}')
                if [ "$reported" != "${semver}" ]; then
                  echo "$bin reports $reported, expected ${semver}" >&2
                  exit 1
                fi
              done
              runHook postInstallCheck
            '';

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
          # Wayland/X11 session (prefers tuna-shell-gtk, respects TUNA_SHELL_BIN).
          nested = pkgs.writeShellScriptBin "tuna-nested" ''
            sock="tuna-nested-$$"
            exec ${tuna-desktop}/bin/tuna-compositor --socket "$sock" \
              --shell-bin "''${TUNA_SHELL_BIN:-${tuna-desktop}/bin/tuna-shell-gtk}" "$@"
          '';
        });

      apps = forAll (pkgs: {
        default = { type = "app"; program = "${self.packages.${pkgs.system}.nested}/bin/tuna-nested"; };
        nested = { type = "app"; program = "${self.packages.${pkgs.system}.nested}/bin/tuna-nested"; };
      });

      devShells = forAll (pkgs:
        let
          smokePython = pkgs.python3.withPackages (ps: [ ps.pygobject3 ps.pyatspi ]);
          smokeFonts = pkgs.makeFontsConf {
            fontDirectories = [ pkgs.adwaita-fonts pkgs.dejavu_fonts ];
          };
        in
        {
          default = pkgs.mkShell {
            inputsFrom = [ self.packages.${pkgs.system}.tuna-desktop ];
            packages = with pkgs; [ cargo rustc rustfmt clippy rust-analyzer just python3 ];
            LIBCLANG_PATH = "${pkgs.libclang.lib}/lib";
          };

          # Headless environment for scripts/tuna-gtk-shell-proof --smoke-only in CI.
          smoke = pkgs.mkShell {
            packages = with pkgs; [
              bashInteractive coreutils gnugrep gnused gawk findutils procps
              dbus glib gsettings-desktop-schemas adwaita-icon-theme
              gtk4 libadwaita gobject-introspection at-spi2-core
              xorg.xorgserver xdotool scrot jq ffmpeg-headless
              libpam-wrapper mesa libglvnd adwaita-fonts dejavu_fonts fontconfig
              smokePython
            ];
            TUNA_PROOF_PYTHON = "${smokePython}/bin/python3";
            TUNA_AT_SPI_LAUNCHER = "${pkgs.at-spi2-core}/libexec/at-spi-bus-launcher";
            TUNA_PAM_WRAPPER_LIB = "${pkgs.libpam-wrapper}/lib/libpam_wrapper.so";
            TUNA_PAM_MATRIX = "${pkgs.libpam-wrapper}/lib/pam_wrapper/pam_matrix.so";
            FONTCONFIG_FILE = smokeFonts;
            __EGL_VENDOR_LIBRARY_DIRS = "${pkgs.mesa}/share/glvnd/egl_vendor.d";
            LIBGL_DRIVERS_PATH = "${pkgs.mesa}/lib/dri";
          };
        });
    };
}
