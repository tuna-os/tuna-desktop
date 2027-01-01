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
            seatd libinput udev libgbm libdrm libxkbcommon pipewire fontconfig
            gtk4 gtk4-layer-shell libadwaita libgweather glib pam libx11
            libxfixes libxi librsvg gdk-pixbuf libsecret libcanberra
            # The cloud drive's TLS: nixpkgs builds aws-lc-sys against this copy only.
            aws-lc
            # Run-time data the GApps wrapper puts on XDG_DATA_DIRS: GNOME's
            # settings schemas, icons and cursors, and the image loaders.
            gsettings-desktop-schemas adwaita-icon-theme libglycin glycin-loaders
          ];
          # Opened by name at run time, so nothing links them and the store
          # has no default search path that would find them.
          dlopened = with pkgs; [
            libglvnd wayland libxkbcommon libx11 libxcb libxcursor libxi
            libxrandr libxfixes libxext libxrender pam librsvg cairo glib
            libwacom libglycin
            # Runa: Vulkan, which draws it, and its fonts.
            vulkan-loader fontconfig freetype
          ];
          nativeBuildInputs = with pkgs; [
            pkg-config rustPlatform.bindgenHook wrapGAppsHook4 glib
          ];
          # Rune and rune-adwaita, which runa/setup would fetch, at the revisions
          # runa/Cargo.toml names. A full revision needs no hash here.
          runaPins = (builtins.fromTOML (builtins.readFile ./runa/Cargo.toml)).dependencies;
          fetchPin = pin: builtins.fetchGit { url = pin.git; inherit (pin) rev; shallow = true; };
          # The shell's font, beside the host's.
          fonts = pkgs.writeText "tuna-fonts.conf" ''
            <?xml version="1.0"?>
            <!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">
            <fontconfig>
              <include ignore_missing="yes">/etc/fonts/fonts.conf</include>
              <dir>${pkgs.adwaita-fonts}/share/fonts</dir>
            </fontconfig>
          '';
        in
        rec {
          # The noise cancellation model; scripts/tuna-mic-model names the same
          # commit and hash, and checks it.
          micModel = pkgs.fetchurl {
            url = "https://raw.githubusercontent.com/ceva-ip/DPDFNet/afa8292f3b8083c3daadd06dbcfe4ff877dd3172/optimized_inference/models/dpdfnet2_48khz_hr/weights.f32";
            sha256 = "cb7248b8fccbff7b32f254ec2ed0061e604514b2ccd98d997cd081a876424e7b";
            name = "dpdfnet2_48khz_hr.f32";
          };

          # The shell (ADR 0027) and its settings app: a workspace of its own, so
          # a build of its own. tuna-desktop below installs and wraps both.
          runa = pkgs.rustPlatform.buildRustPackage {
            pname = "runa-tuna";
            version = semver;
            src = self;
            cargoRoot = "runa";
            buildAndTestSubdir = "runa";
            cargoLock = {
              lockFile = ./runa/Cargo.lock;
              # rune-desktop, at a full revision: no hash, as for the pins above.
              allowBuiltinFetchGit = true;
            };
            postPatch = ''
              patchShebangs runa/setup
              runa/setup ${fetchPin runaPins.rune} ${fetchPin runaPins.adw}
            '';
            nativeBuildInputs = with pkgs; [ pkg-config rustPlatform.bindgenHook glib git ];
            buildInputs = with pkgs; [ glib libgweather pipewire libxkbcommon ];
            # Its tests run in runa.yml.
            doCheck = false;
            # Without it Runa offers no settings: neither in the app grid nor in
            # quick settings.
            postInstall = ''
              install -Dm0644 -t $out/share/applications \
                runa/.deps/rune-adwaita/apps/tuna-settings/data/org.tunaos.Settings.desktop
            '';
            TUNA_VERSION = "v${semver}";
            meta = {
              description = "Tuna Desktop's shell and settings app, drawn with Rune";
              homepage = "https://github.com/tuna-os/tuna-desktop";
              license = pkgs.lib.licenses.gpl3Plus;
              mainProgram = "runa-tuna";
              platforms = systems;
            };
          };

          tuna-desktop = pkgs.rustPlatform.buildRustPackage {
            pname = "tuna-desktop";
            version = semver;
            src = self;
            cargoLock = {
              lockFile = ./Cargo.lock;
              # The jxl crates come from a git pin, not crates.io, so
              # importCargoLock needs their checkout hash (see #3577).
              # All thirteen share one checkout, submodules included, hence one hash.
              outputHashes = {
                "jxl-bitstream-1.1.0" = "sha256-BYHdCKExVZxNooF9Nu1zOyNeB5m7uz0ynR8fudyABfg=";
                "jxl-coding-1.0.1" = "sha256-BYHdCKExVZxNooF9Nu1zOyNeB5m7uz0ynR8fudyABfg=";
                "jxl-color-0.11.0" = "sha256-BYHdCKExVZxNooF9Nu1zOyNeB5m7uz0ynR8fudyABfg=";
                "jxl-frame-0.13.3" = "sha256-BYHdCKExVZxNooF9Nu1zOyNeB5m7uz0ynR8fudyABfg=";
                "jxl-grid-0.6.2" = "sha256-BYHdCKExVZxNooF9Nu1zOyNeB5m7uz0ynR8fudyABfg=";
                "jxl-image-0.13.0" = "sha256-BYHdCKExVZxNooF9Nu1zOyNeB5m7uz0ynR8fudyABfg=";
                "jxl-jbr-0.2.1" = "sha256-BYHdCKExVZxNooF9Nu1zOyNeB5m7uz0ynR8fudyABfg=";
                "jxl-modular-0.11.3" = "sha256-BYHdCKExVZxNooF9Nu1zOyNeB5m7uz0ynR8fudyABfg=";
                "jxl-oxide-0.12.6" = "sha256-BYHdCKExVZxNooF9Nu1zOyNeB5m7uz0ynR8fudyABfg=";
                "jxl-oxide-common-1.0.0" = "sha256-BYHdCKExVZxNooF9Nu1zOyNeB5m7uz0ynR8fudyABfg=";
                "jxl-render-0.12.4" = "sha256-BYHdCKExVZxNooF9Nu1zOyNeB5m7uz0ynR8fudyABfg=";
                "jxl-threadpool-1.0.0" = "sha256-BYHdCKExVZxNooF9Nu1zOyNeB5m7uz0ynR8fudyABfg=";
                "jxl-vardct-0.11.1" = "sha256-BYHdCKExVZxNooF9Nu1zOyNeB5m7uz0ynR8fudyABfg=";
              };
            };
            inherit buildInputs nativeBuildInputs;
            cargoBuildFlags = [
              "-p" "tuna-compositor" "-p" "tuna-shell-host" "-p" "tuna-shell-gtk"
              "-p" "tuna-wallpaper-svg" "-p" "tuna-x11-frames" "-p" "tuna-greeter"
              "-p" "tuna-clouddrive" "-p" "tuna-extensions-app" "-p" "tuna-speaker-dsp" "-p" "tuna-mic-dsp"
            ];
            # The workspace suite needs a seat, GPU and session buses.
            doCheck = false;
            TUNA_VERSION = "v${semver}";
            postInstall = ''
              install -Dm0644 -t $out/share/glib-2.0/schemas \
                share/glib-2.0/schemas/org.tuna.shell.gschema.xml
              glib-compile-schemas $out/share/glib-2.0/schemas
              # Copies, not links: the compositor starts the shell beside its own
              # program, and Runa falls back to the GTK shell beside its own.
              install -Dm0755 -t $out/bin ${runa}/bin/runa-tuna ${runa}/bin/tuna-settings
              # Where Runa looks for it, beside its own folder. A library to load, not to link.
              mkdir -p $out/libexec/tuna-audio
              mv $out/lib/libtuna_{speaker,mic}_dsp.so $out/libexec/tuna-audio/
              mkdir model
              ln -s ${micModel} model/${micModel.name}
              TUNA_MIC_MODEL_SRC=model bash scripts/tuna-mic-model $out/libexec/tuna-audio
              install -Dm0644 -t $out/share/applications ${runa}/share/applications/*.desktop
            '';
            # Runa opens tuna-settings by name, and no profile has it in a
            # session that `nix run` starts.
            preFixup = ''
              gappsWrapperArgs+=(--suffix PATH : "$out/bin")
            '';
            # After fixup, which drops run paths no linked library needs.
            postFixup = ''
              find $out/bin -type f -print0 | while IFS= read -r -d "" bin; do
                if isELF "$bin"; then
                  patchelf --add-rpath ${pkgs.lib.makeLibraryPath dlopened} "$bin"
                fi
              done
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
          # Wayland/X11 session (same launch as scripts/tuna-nested).
          # The compositor takes the first free wayland-N (wayland-1 inside
          # a wayland-0 desktop), as nested Mutter does; --socket overrides.
          nested = pkgs.writeShellScriptBin "tuna-nested" ''
            # The package's wrapper prefixes XDG_DATA_DIRS; unset, it means
            # these, and the session must still list the host's apps.
            export XDG_DATA_DIRS="''${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
            # Only NixOS has /run/opengl-driver. Elsewhere the host's GL
            # drivers cannot load beside Nix's libc, so use Mesa from Nix.
            if [ ! -e /run/opengl-driver ] && [ -z "''${__EGL_VENDOR_LIBRARY_FILENAMES:-}" ]; then
              export __EGL_VENDOR_LIBRARY_FILENAMES=${pkgs.mesa}/share/glvnd/egl_vendor.d/50_mesa.json
              export LIBGL_DRIVERS_PATH=${pkgs.mesa}/lib/dri
              export GBM_BACKENDS_PATH=${pkgs.mesa}/lib/gbm
            fi
            # The same for Vulkan, which draws Runa. With Mesa's software driver,
            # for a graphics card without one.
            if [ ! -e /run/opengl-driver ] && [ -z "''${VK_DRIVER_FILES:-}''${VK_ICD_FILENAMES:-}" ]; then
              export VK_DRIVER_FILES=${pkgs.mesa}/share/vulkan/icd.d
            fi
            export FONTCONFIG_FILE="''${FONTCONFIG_FILE:-${fonts}}"
            exec ${tuna-desktop}/bin/tuna-compositor "$@"
          '';
        });

      apps = forAll (pkgs: {
        default = { type = "app"; program = "${self.packages.${pkgs.stdenv.hostPlatform.system}.nested}/bin/tuna-nested"; };
        nested = { type = "app"; program = "${self.packages.${pkgs.stdenv.hostPlatform.system}.nested}/bin/tuna-nested"; };
      });

      devShells = forAll (pkgs: {
        default = pkgs.mkShell {
          inputsFrom = [ self.packages.${pkgs.stdenv.hostPlatform.system}.tuna-desktop ];
          packages = with pkgs; [ cargo rustc rustfmt clippy rust-analyzer just python3 ];
          # For tuna-assisted and tuna-assist-app, which the package above does not build.
          buildInputs = (with pkgs.gst_all_1; [ gstreamer gst-plugins-base gst-plugins-good ])
            # pipewiresrc.
            ++ [ pkgs.pipewire ];
          LIBCLANG_PATH = "${pkgs.libclang.lib}/lib";
        };
      });
    };
}
