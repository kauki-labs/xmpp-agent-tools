{
  description = "xmpp-agent-tools: a Rust workspace, built and checked with Nix";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-parts.url = "github:hercules-ci/flake-parts";
    rust-overlay.url = "github:oxalica/rust-overlay";
    crane.url = "github:ipetkov/crane";
    treefmt-nix.url = "github:numtide/treefmt-nix";
    # Used by the template check only: no output of this flake needs it.
    # nix-darwin must be on the branch of the nixpkgs release it is used with (it refuses a mismatch).
    # nixpkgs follows nixos-unstable, so nix-darwin follows master.
    nix-darwin.url = "github:nix-darwin/nix-darwin/master";
    # Used by the checks only: no output of this flake needs it, and a consumer's own home-manager is not touched.
    home-manager.url = "github:nix-community/home-manager";

    flake-parts.inputs.nixpkgs-lib.follows = "nixpkgs";
    rust-overlay.inputs.nixpkgs.follows = "nixpkgs";
    treefmt-nix.inputs.nixpkgs.follows = "nixpkgs";
    nix-darwin.inputs.nixpkgs.follows = "nixpkgs";
    home-manager.inputs.nixpkgs.follows = "nixpkgs";
  };

  outputs =
    inputs@{ flake-parts, ... }:
    let
      # A stable key: a host that imports the default module and a single module (or the default twice) sees one module, not two
      # declarations of the same options.
      withKey = key: module: {
        inherit key;
        imports = [ module ];
      };
    in
    flake-parts.lib.mkFlake { inherit inputs; } {
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ];
      imports = [ inputs.treefmt-nix.flakeModule ];

      # The NixOS module of the rights service. It runs nothing by itself: a host enables it.
      flake.nixosModules.xmpp-agent-rights = withKey "xmpp-agent-tools/nixosModules.xmpp-agent-rights" (
        import ./nix/rights-module.nix { inherit (inputs) self; }
      );

      # The NixOS module of the agent. It runs nothing by itself: a host enables it.
      flake.nixosModules.xmpp-agent = withKey "xmpp-agent-tools/nixosModules.xmpp-agent" (
        import ./nix/agent-module.nix { inherit (inputs) self; }
      );

      # The nix-darwin module of the agent: a launchd user agent. It runs nothing by itself: a host enables it.
      flake.darwinModules.xmpp-agent = withKey "xmpp-agent-tools/darwinModules.xmpp-agent" (
        import ./nix/agent-darwin-module.nix { inherit (inputs) self; }
      );

      # `nix flake init -t github:kauki-labs/xmpp-agent-tools`: a host on NixOS and on macOS that runs the agent, with placeholder values.
      flake.templates.default = {
        path = ./templates/default;
        description = "A host that runs xmpp-agent, on NixOS and on macOS (nix-darwin)";
      };
      # The home-manager module of the agent: one agent for one user, a systemd user unit on Linux and a launchd agent on macOS.
      flake.homeManagerModules.xmpp-agent = withKey "xmpp-agent-tools/homeManagerModules.xmpp-agent" (
        import ./nix/agent-home-manager-module.nix { inherit (inputs) self; }
      );

      # The same option set and the same agent.toml as the modules, for a consumer that wires its own service.
      flake.lib = import ./nix/lib.nix { inherit (inputs) self; };

      # One import for a host: every module of the platform. The individual modules stay exported.
      flake.nixosModules.default.imports = [
        inputs.self.nixosModules.xmpp-agent
        inputs.self.nixosModules.xmpp-agent-rights
      ];
      flake.darwinModules.default.imports = [ inputs.self.darwinModules.xmpp-agent ];

      # Adds the three packages to a consumer's pkgs, built for its own platform. The consumer's nixpkgs is not changed or followed.
      flake.overlays.default =
        final: _prev:
        let
          system = final.stdenv.hostPlatform.system;
          # The attribute names must not depend on `final`: a lookup of `pkgs.xmpp-agent` would loop. On a platform outside `systems`
          # the packages themselves fail, with a message that names it.
          package =
            name:
            inputs.self.packages.${system}.${name}
              or (throw ((import ./nix/messages.nix).noPackage name system));
        in
        builtins.listToAttrs (
          map
            (name: {
              inherit name;
              value = package name;
            })
            [
              "xmpp-agent"
              "xmpp-agent-provision"
              "xmpp-agent-rights"
            ]
        );

      perSystem =
        {
          config,
          system,
          ...
        }:
        let
          pkgs = import inputs.nixpkgs {
            inherit system;
            overlays = [ (import inputs.rust-overlay) ];
          };

          xat = import ./nix/xmpp-agent-tools.nix {
            inherit inputs pkgs;
          };
        in
        {
          # Rust formatting and Nix formatting. `nix fmt` formats; `checks.fmt` only checks.
          treefmt = {
            projectRootFile = "flake.nix";
            flakeCheck = false;
            programs = {
              nixfmt.enable = true;
              rustfmt = {
                enable = true;
                package = xat.rustToolchain;
                edition = "2024";
              };
            };
          };
          formatter = config.treefmt.build.wrapper;

          # One named output per CI check: `nix build -L .#checks.<system>.<name>`.
          checks =
            xat.checks
            // import ./nix/rights-check.nix {
              inherit inputs pkgs;
              package = xat.rightsPackage;
              module = inputs.self.nixosModules.xmpp-agent-rights;
            }
            // import ./nix/agent-check.nix {
              inherit inputs pkgs;
              package = xat.agentPackage;
              module = inputs.self.nixosModules.xmpp-agent or null;
            }
            // import ./nix/agent-darwin-check.nix {
              inherit inputs pkgs;
              package = xat.agentPackage;
              module = inputs.self.darwinModules.xmpp-agent or null;
              defaultModule = inputs.self.darwinModules.default or null;
            }
            // import ./nix/outputs-shape-check.nix {
              inherit pkgs;
              # `self.outputs` is what the flake's `outputs` function returned: no source information, no revisions.
              outputs = inputs.self.outputs;
            }
            // import ./nix/template-check.nix {
              inherit inputs pkgs;
              package = xat.agentPackage;
              template = inputs.self.templates.default or null;
            }
            // import ./nix/mac-builder-check.nix {
              inherit inputs pkgs;
              darwinModule = inputs.self.darwinModules.default;
            }
            // import ./nix/home-manager-check.nix {
              inherit inputs pkgs;
              package = xat.agentPackage;
              module = inputs.self.homeManagerModules.xmpp-agent or null;
            }
            // import ./nix/lib-check.nix {
              inherit inputs pkgs;
              package = xat.agentPackage;
              flakeLib = inputs.self.lib or null;
              nixosModule = inputs.self.nixosModules.xmpp-agent;
            }
            // import ./nix/default-modules-check.nix {
              inherit inputs pkgs;
              module = inputs.self.nixosModules.default or null;
              agentModule = inputs.self.nixosModules.xmpp-agent;
              rightsModule = inputs.self.nixosModules.xmpp-agent-rights;
            }
            // import ./nix/overlay-check.nix {
              inherit inputs pkgs;
              overlay = inputs.self.overlays.default or null;
              nixosModule = inputs.self.nixosModules.xmpp-agent;
              rightsModule = inputs.self.nixosModules.xmpp-agent-rights;
            }
            // import ./nix/packages-check.nix {
              inherit pkgs;
              packages = config.packages;
            }
            // import ./nix/image-check.nix {
              inherit pkgs;
              packages = config.packages;
            }
            // {
              fmt = config.treefmt.build.check inputs.self;
            };

          # The workspace build: the libraries and the binaries (`xmpp-agent-rooms`).
          packages = {
            default = xat.package;
            xmpp-agent-rights = xat.rightsPackage;
            xmpp-agent = xat.agentPackage;
            xmpp-agent-provision = xat.provisionPackage;
          }
          // pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
            xmpp-agent-image = xat.agentImage;
            xmpp-agent-provision-image = xat.provisionImage;
            xmpp-agent-rights-image = xat.rightsImage;
          };

          # `nix run .#audit`: cargo audit against a fresh clone of the RustSec database (the weekly workflow runs it).
          apps.audit = {
            type = "app";
            program = pkgs.lib.getExe (
              pkgs.writeShellApplication {
                name = "audit";
                runtimeInputs = [ pkgs.cargo-audit ];
                text = "cargo-audit audit";
              }
            );
          };

          devShells.default = xat.craneLib.devShell {
            checks = config.checks;
            packages = [
              config.treefmt.build.wrapper
            ]
            ++ xat.devShellPackages
            # nixpkgs marks release-plz broken on darwin; the release job runs on Linux.
            ++ pkgs.lib.optionals pkgs.stdenv.isLinux [ pkgs.release-plz ];
          };
        };
    };
}
