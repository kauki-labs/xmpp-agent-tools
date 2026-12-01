# Checks of the xmpp-agent NixOS module. The module checks are evaluations: they need no VM and no network. The settings checks run the
# real binary against the file the module renders.
{
  inputs,
  pkgs,
  package,
  module,
}:
let
  lib = pkgs.lib;
  system = "x86_64-linux";
  linux = inputs.nixpkgs.legacyPackages.${system};
  evaluated =
    extra:
    inputs.nixpkgs.lib.nixosSystem {
      inherit system;
      modules = [
        (
          assert lib.assertMsg (module != null) "nixosModules.xmpp-agent is not exported";
          module
        )
        {
          services.xmpp-agent = {
            enable = true;
            package = linux.writeShellScriptBin "xmpp-agent" "";
            jid = "agent@chat.example.org";
            passwordFile = "/run/secrets/agent-password";
            cwd = "/var/lib/xmpp-agent/work";
            allowed = [ "alice@chat.example.org" ];
            approvers = [ "alice@chat.example.org" ];
            logPath = "/var/log/xmpp-agent/agent.log";
          }
          // extra;
          system.stateVersion = "25.11";
        }
      ];
    };
  # The parts of the unit the assertions read. Store paths are cut to their name: the check must not build the Linux package.
  describe =
    extra:
    let
      unit = (evaluated extra).config.systemd.services.xmpp-agent;
    in
    builtins.unsafeDiscardStringContext (
      builtins.toJSON {
        inherit (unit.serviceConfig)
          ExecStart
          DynamicUser
          LoadCredential
          NoNewPrivileges
          ProtectSystem
          PrivateTmp
          ReadWritePaths
          ;
        wantedBy = unit.wantedBy;
        after = unit.after;
      }
    );
  render = extra: (evaluated extra).config.services.xmpp-agent.settings;
  toml = extra: (pkgs.formats.toml { }).generate "agent.toml" (render extra);
  # Only this module's assertions: a bare NixOS system also fails its own (no boot loader, no root file system).
  failed =
    extra:
    builtins.filter (a: !a.assertion && lib.hasPrefix "xmpp-agent:" a.message)
      (evaluated extra).config.assertions;
  messages = extra: builtins.toJSON (map (a: a.message) (failed extra));
  # An option value outside the agent's bounds must fail at evaluation, not later in `--check-config`.
  refused = extra: !(builtins.tryEval (builtins.deepSeq (render extra) true)).success;
  bounds = [
    {
      name = "signing.windowSecs 0 is refused";
      ok = refused { signing.windowSecs = 0; };
    }
    {
      name = "signing.windowSecs 3601 is refused";
      ok = refused { signing.windowSecs = 3601; };
    }
    {
      name = "signing.windowSecs 1 and 3600 are accepted";
      ok = !(refused { signing.windowSecs = 1; }) && !(refused { signing.windowSecs = 3600; });
    }
    {
      name = "signing.skewSecs 0 is refused";
      ok = refused { signing.skewSecs = 0; };
    }
    {
      name = "signing.skewSecs 301 is refused";
      ok = refused { signing.skewSecs = 301; };
    }
    {
      name = "signing.skewSecs 1 and 300 are accepted";
      ok = !(refused { signing.skewSecs = 1; }) && !(refused { signing.skewSecs = 300; });
    }
    {
      name = "approvalTimeoutSecs 0 and 86401 are refused";
      ok = refused { approvalTimeoutSecs = 0; } && refused { approvalTimeoutSecs = 86401; };
    }
    {
      name = "approvalTimeoutSecs 1 and 86400 are accepted";
      ok = !(refused { approvalTimeoutSecs = 1; }) && !(refused { approvalTimeoutSecs = 86400; });
    }
  ];
  outOfBounds = map (c: c.name) (builtins.filter (c: !c.ok) bounds);
  # xmppProxy: the assertions refuse what the agent refuses at load, so a bad value fails at evaluation. A credential in the value is
  # refused without the message repeating it.
  proxied = {
    serverHost = "chat.example.org";
    xmppProxy = "127.0.0.1:3128";
  };
  # A bare NixOS system also fails assertions of its own (no boot loader, no root file system): only this module's count.
  ours = extra: builtins.filter (a: lib.hasPrefix "xmpp-agent:" a.message) (failed extra);
  asserted = extra: ours extra != [ ];
  proxyCases = [
    {
      name = "a proxy with a server host is accepted";
      ok = !(asserted proxied);
    }
    {
      name = "http:// is accepted";
      ok = !(asserted (proxied // { xmppProxy = "http://127.0.0.1:3128"; }));
    }
    {
      name = "user and password in the value are refused";
      ok = asserted (proxied // { xmppProxy = "user:s3cret@127.0.0.1:3128"; });
    }
    {
      name = "the refusal does not repeat the value";
      ok =
        !(lib.hasInfix "s3cret" (
          builtins.toJSON (
            map (a: a.message) (ours (proxied // { xmppProxy = "user:s3cret@127.0.0.1:3128"; }))
          )
        ));
    }
    {
      name = "https and socks are refused";
      ok =
        asserted (proxied // { xmppProxy = "https://127.0.0.1:3128"; })
        && asserted (proxied // { xmppProxy = "socks5://127.0.0.1:1080"; });
    }
    {
      name = "a missing port, port 0 and an empty value are refused";
      ok =
        asserted (proxied // { xmppProxy = "127.0.0.1"; })
        && asserted (proxied // { xmppProxy = "127.0.0.1:0"; })
        && asserted (proxied // { xmppProxy = ""; });
    }
    {
      name = "a proxy without a server host is refused";
      ok = asserted { xmppProxy = "127.0.0.1:3128"; };
    }
    {
      name = "no proxy is no assertion";
      ok = !(asserted { });
    }
  ];
  badProxyCases = map (c: c.name) (builtins.filter (c: !c.ok) proxyCases);
in
{
  agent-bounds =
    assert lib.assertMsg (
      outOfBounds == [ ]
    ) "option bounds do not match the agent: ${builtins.toJSON outOfBounds}";
    pkgs.runCommand "xmpp-agent-bounds" { } "touch $out";

  agent-proxy-options =
    assert lib.assertMsg (
      badProxyCases == [ ]
    ) "xmppProxy assertions do not match the agent: ${builtins.toJSON badProxyCases}";
    pkgs.runCommand "xmpp-agent-proxy-options" { } "touch $out";

  # The binary accepts the file the module writes with a proxy, and the key is absent without one.
  agent-proxy-settings = pkgs.runCommand "xmpp-agent-proxy-settings" { } ''
    export XAT_PASSWORD=placeholder XAT_CWD="$PWD"
    grep -q 'xmpp_proxy = "127.0.0.1:3128"' ${toml proxied}
    ${package}/bin/xmpp-agent --check-config --config ${toml proxied} | grep -q 'config ok'
    ! grep -q xmpp_proxy ${toml { }}
    touch $out
  '';

  agent-module = pkgs.runCommand "xmpp-agent-module" { nativeBuildInputs = [ pkgs.jq ]; } ''
    echo '${describe { }}' > unit.json
    jq -e '.ExecStart | test("xmpp-agent --config ")' unit.json
    jq -e '.DynamicUser == true and .NoNewPrivileges == true and .ProtectSystem == "strict" and .PrivateTmp == true' unit.json
    jq -e '.LoadCredential == ["password:/run/secrets/agent-password"]' unit.json
    jq -e '.ReadWritePaths | index("/var/lib/xmpp-agent/work") and index("/var/log/xmpp-agent")' unit.json
    jq -e '.wantedBy == ["multi-user.target"] and (.after | index("network-online.target"))' unit.json
    touch $out
  '';

  # The binary accepts the file the module writes. The password comes from the environment here, so the check needs no secret file.
  agent-settings = pkgs.runCommand "xmpp-agent-settings" { } ''
    export XAT_PASSWORD=placeholder XAT_CWD="$PWD"
    ${package}/bin/xmpp-agent --check-config --config ${toml { }} | grep -q 'config ok'
    touch $out
  '';

  # The agent reads the password from the path the module renders. `XAT_PASSWORD` and `XAT_PASSWORD_FILE` are unset here: either one
  # would win over the file's `password_file`, so a wrong rendered path would still pass the checks that set `XAT_PASSWORD`.
  # `SECRET_ENV` in crates/xmpp-agent/src/config.rs lists both. The password file is read only when neither is set.
  agent-password-file = pkgs.runCommand "xmpp-agent-password-file" { } ''
    unset XAT_PASSWORD XAT_PASSWORD_FILE
    export XAT_CWD="$PWD"
    rendered=/run/credentials/xmpp-agent.service/password
    printf 'placeholder-secret\n' > secret
    # the rendered file, with its password path pointed at a real file
    cp ${toml { }} good.toml && chmod u+w good.toml
    grep -q "password_file = \"$rendered\"" good.toml
    sed -i "s|password_file = \"$rendered\"|password_file = \"$PWD/secret\"|" good.toml
    ! grep -q "$rendered" good.toml
    ${package}/bin/xmpp-agent --check-config --config good.toml | grep -q 'config ok'
    # the same file with a path that does not exist: the start is refused, and the error holds no secret
    sed -i "s|password_file = \"$PWD/secret\"|password_file = \"$PWD/missing\"|" good.toml
    code=0
    ${package}/bin/xmpp-agent --check-config --config good.toml 2> err || code=$?
    test "$code" = 2
    ! grep -q 'placeholder-secret' err
    touch $out
  '';

  # Its parser refuses an unknown key, so a password written into the file stops the start: the check fails if the module ever lets one through.
  # The parser reports the line only, never the key or its value, so the error must name neither.
  agent-settings-unknown-key = pkgs.runCommand "xmpp-agent-settings-unknown-key" { } ''
    export XAT_PASSWORD=placeholder XAT_CWD="$PWD"
    cp ${toml { }} bad.toml && chmod u+w bad.toml
    echo 'password = "placeholder"' >> bad.toml
    code=0
    ${package}/bin/xmpp-agent --check-config --config bad.toml 2> err || code=$?
    test "$code" = 2
    grep -q 'not valid TOML' err
    ! grep -q 'placeholder' err
    touch $out
  '';

  # The password file is a path outside the Nix store, and the rendered file carries the credential path, never the secret.
  agent-no-secret = pkgs.runCommand "xmpp-agent-no-secret" { nativeBuildInputs = [ pkgs.jq ]; } ''
    echo '${messages { passwordFile = "${linux.hello}/share/password"; }}' > refused.json
    jq -e 'length >= 1 and (.[0] | test("password"))' refused.json
    echo '${messages { passwordFile = "relative/password"; }}' > relative.json
    jq -e 'length >= 1' relative.json
    echo '${messages { }}' > ok.json
    jq -e 'length == 0' ok.json
    grep -q 'password_file = "/run/credentials/xmpp-agent.service/password"' ${toml { }}
    ! grep -q '/run/secrets' ${toml { }}
    touch $out
  '';
}
