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
  failed = extra: builtins.filter (a: !a.assertion) (evaluated extra).config.assertions;
  messages = extra: builtins.toJSON (map (a: a.message) (failed extra));
in
{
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

  # Its parser refuses an unknown key, so a password written into the file stops the start: the check fails if the module ever lets one through.
  agent-settings-unknown-key = pkgs.runCommand "xmpp-agent-settings-unknown-key" { } ''
    export XAT_PASSWORD=placeholder XAT_CWD="$PWD"
    cp ${toml { }} bad.toml && chmod u+w bad.toml
    echo 'password = "placeholder"' >> bad.toml
    ! ${package}/bin/xmpp-agent --check-config --config bad.toml 2> err
    grep -q 'password' err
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
