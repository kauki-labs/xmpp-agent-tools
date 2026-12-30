# Checks the Linux OCI container images: each archive holds a valid manifest and config JSON
# with non-root user 65532:65532, SSL_CERT_FILE, the expected Entrypoint, and OCI source label.
{ pkgs, packages }:
let
  images = [
    {
      attr = "xmpp-agent-image";
      bin = "xmpp-agent";
    }
    {
      attr = "xmpp-agent-provision-image";
      bin = "xmpp-agent-provision";
    }
    {
      attr = "xmpp-agent-rights-image";
      bin = "xmpp-agent-rights";
    }
  ];
  check =
    { attr, bin }:
    assert pkgs.lib.assertMsg (packages ? ${attr}) "packages.${attr} is not exported";
    pkgs.runCommand "xmpp-agent-tools-check-${attr}"
      {
        nativeBuildInputs = [
          pkgs.python3
        ];
      }
      ''
        python3 - "${bin}" <<'PY'
        import json, sys, tarfile

        bin_name = sys.argv[1]
        with tarfile.open("${packages.${attr}}", "r:*") as tf:
            manifest = json.load(tf.extractfile("manifest.json"))
            assert len(manifest) == 1, f"expected 1 manifest entry, got {len(manifest)}"
            cfg = json.load(tf.extractfile(manifest[0]["Config"]))["config"]

        assert cfg.get("User") == "65532:65532", f"unexpected User: {cfg.get('User')!r}"
        ep = cfg.get("Entrypoint") or []
        assert len(ep) == 1 and ep[0].endswith(f"/bin/{bin_name}"), f"unexpected Entrypoint: {ep!r}"
        env = cfg.get("Env") or []
        assert any(e.startswith("SSL_CERT_FILE=") for e in env), f"missing SSL_CERT_FILE in Env: {env!r}"
        labels = cfg.get("Labels") or {}
        assert labels.get("org.opencontainers.image.source") == "https://github.com/kauki-labs/xmpp-agent-tools", (
            f"unexpected source label: {labels!r}"
        )
        assert labels.get("org.opencontainers.image.description"), f"missing description label: {labels!r}"
        PY
        touch $out
      '';
in
pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux (
  builtins.listToAttrs (
    map (img: {
      name = "image-${img.bin}";
      value = check img;
    }) images
  )
)
