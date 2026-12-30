# xmpp-agent-tools.nix: the Rust workspace's toolchain, build, checks and dev-shell tools.
#
# Everything specific to this repo's targets lives here; flake.nix only wires it into flake-parts.
{
  inputs,
  pkgs,
}:
let
  # The toolchain is pinned here and by flake.lock; keep `rust-version` in Cargo.toml at or below it.
  rustToolchain = pkgs.rust-bin.stable."1.95.0".default.override {
    extensions = [
      "clippy"
      "rustfmt"
    ];
  };
  craneLib = (inputs.crane.mkLib pkgs).overrideToolchain rustToolchain;

  commonArgs = {
    # The Cargo sources, plus the Python oracle of the provisioner's parity test: `cleanCargoSource` drops it, and the test that pins
    # it by hash needs it in the sandbox. Also the signature vectors of the signing crate, which its tests read. (The parity run itself needs Prosody and Python with slixmpp, so it is not a flake check.)
    src = pkgs.lib.fileset.toSource {
      root = ./..;
      fileset = pkgs.lib.fileset.unions [
        (craneLib.fileset.commonCargoSources ./..)
        ./../crates/xmpp-agent-provision/tests/oracle
        ./../crates/xmpp-agent-signing/tests/vectors
      ];
    };
    pname = "xmpp-agent-tools";
    version = "0.1.0";
    strictDeps = true;
  };
  # The dependencies compile once and every check below reuses them.
  cargoArtifacts = craneLib.buildDepsOnly commonArgs;
  withDeps = commonArgs // {
    inherit cargoArtifacts;
  };

  # The Python side (the CI scripts and the tools not yet ported). Standard library only, plus coverage for the floor.
  pythonSrc = pkgs.lib.cleanSource ../.;
  python = pkgs.python3.withPackages (ps: [ ps.coverage ]);
  # Every Python check copies the source to a writable directory first: the tests write caches, and the scrub and mutation
  # checks need a git repository (they scan tracked files).
  pythonCheck =
    name: nativeBuildInputs: script:
    pkgs.runCommand "xmpp-agent-tools-${name}"
      {
        nativeBuildInputs = [
          python
          pkgs.git
        ]
        ++ nativeBuildInputs;
        PYTHONDONTWRITEBYTECODE = "1";
      }
      ''
        cp -r ${pythonSrc} work
        chmod -R u+w work
        cd work
        git init -q . && git add .
        ${script}
        touch $out
      '';
  # Their tests run in `checks.test`, so these builds skip them.
  binaryPackage =
    name:
    craneLib.buildPackage (
      withDeps
      // {
        pname = name;
        cargoExtraArgs = "--locked -p ${name} --bin ${name}";
        doCheck = false;
        meta.mainProgram = name;
      }
    );

  mkImage =
    {
      name,
      package,
      description,
    }:
    pkgs.dockerTools.buildLayeredImage {
      inherit name;
      tag = "latest";
      contents = [ pkgs.cacert ];
      config = {
        User = "65532:65532";
        Entrypoint = [ "${package}/bin/${name}" ];
        Env = [
          "SSL_CERT_FILE=${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt"
        ];
        Labels = {
          "org.opencontainers.image.source" = "https://github.com/kauki-labs/xmpp-agent-tools";
          "org.opencontainers.image.description" = description;
        };
      };
    };
in
{
  inherit rustToolchain craneLib;

  # One named output per CI check: `nix build -L .#checks.<system>.<name>`.
  checks = {
    clippy = craneLib.cargoClippy (
      withDeps // { cargoClippyExtraArgs = "--all-targets -- --deny warnings"; }
    );
    test = craneLib.cargoTest withDeps;

    # Unit tests with branch coverage and a floor of 90%.
    py-tests = pythonCheck "py-tests" [ ] ''
      PYTHONPATH=ci python -m coverage run --branch --source=ci -m unittest discover -s tests -t .
      python -m coverage report -m --fail-under=90
    '';
    # Every one-line mutation must fail the tests.
    mutation = pythonCheck "mutation" [ ] "python scripts/mutation-check.py";
    # No internal hostnames, private addresses, home paths or personal names in this public repository.
    scrub = pythonCheck "scrub" [ ] "python ci/scrub.py";
    # Workflow lint. zizmor runs offline: its online audits need a token and the network.
    workflows =
      pythonCheck "workflows"
        [
          pkgs.actionlint
          pkgs.zizmor
        ]
        ''
          actionlint .github/workflows/*.yaml
          zizmor --offline --format plain .github/workflows
        '';
  };

  # The workspace build. It holds the libraries only; the binaries land here when they exist.
  package = craneLib.buildPackage withDeps;

  # The rights service alone. Its tests run in `checks.test`, so the build skips them.
  rightsPackage = craneLib.buildPackage (
    withDeps
    // {
      pname = "xmpp-agent-rights";
      cargoExtraArgs = "--locked -p xmpp-agent-rights --bin xmpp-agent-rights";
      doCheck = false;
      meta.mainProgram = "xmpp-agent-rights";
    }
  );

  # The agent and the provisioner.
  agentPackage = binaryPackage "xmpp-agent";
  provisionPackage = binaryPackage "xmpp-agent-provision";

  # Minimal non-root OCI container images (Linux only; evaluated under stdenv.hostPlatform.isLinux in flake.nix).
  agentImage = mkImage {
    name = "xmpp-agent";
    package = binaryPackage "xmpp-agent";
    description = "Connect humans on XMPP to a coding agent over ACP";
  };
  provisionImage = mkImage {
    name = "xmpp-agent-provision";
    package = binaryPackage "xmpp-agent-provision";
    description = "Prosody XMPP account and room provisioner for sandboxed agents";
  };
  rightsImage = mkImage {
    name = "xmpp-agent-rights";
    package = binaryPackage "xmpp-agent-rights";
    description = "HTTP rights service managing Prosody XMPP rooms and memberships";
  };

  devShellPackages = [
    pkgs.cargo-mutants
    pkgs.actionlint
    pkgs.zizmor
    # slixmpp is the Python oracle of `crates/xmpp-agent-provision/tests/parity.rs`.
    (pkgs.python3.withPackages (ps: [ ps.slixmpp ]))
  ]
  # The tests in `crates/*/tests/prosody.rs` need a Prosody, openssl, `kill` and (for the signed messages) gpg. They run in the dev shell, not as a flake
  # check: the Nix build sandbox has no resolv.conf, and the XMPP client times out there. nixpkgs builds prosody for Linux only.
  ++ pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [
    pkgs.prosody
    pkgs.openssl
    pkgs.procps
    pkgs.gnupg
  ];
}
