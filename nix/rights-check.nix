# Checks of the rights service package and module. The module check is an evaluation: it needs no VM and no network.
{
  inputs,
  pkgs,
  package,
  module,
}:
let
  system = "x86_64-linux";
  linux = inputs.nixpkgs.legacyPackages.${system};
  evaluated =
    extra:
    inputs.nixpkgs.lib.nixosSystem {
      inherit system;
      modules = [
        module
        {
          services.xmpp-agent-rights = {
            enable = true;
            package = linux.writeShellScriptBin "xmpp-agent-rights" "";
            domain = "chat.example.org";
            controlRoom = "org_control@rooms.chat.example.org";
            certificateFile = "/run/secrets/cert.pem";
            privateKeyFile = "/run/secrets/key.pem";
            tokensFile = "/run/secrets/tokens";
            adminPasswordFile = "/run/secrets/admin-password";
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
      config = (evaluated extra).config;
      unit = config.systemd.services.xmpp-agent-rights;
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
          ;
        environment = unit.environment;
        wantedBy = unit.wantedBy;
        after = unit.after;
      }
    );
  settings =
    (pkgs.formats.toml { }).generate "settings.toml"
      (evaluated { xmppHost = "xmpp.example.org"; }).config.services.xmpp-agent-rights.settings;
in
{
  rights-package = pkgs.runCommand "xmpp-agent-rights-package" { } ''
    ${package}/bin/xmpp-agent-rights --version | grep -q xmpp-agent-rights
    touch $out
  '';
  rights-module = pkgs.runCommand "xmpp-agent-rights-module" { nativeBuildInputs = [ pkgs.jq ]; } ''
    echo '${describe { }}' > unit.json
    jq -e '.ExecStart | test("xmpp-agent-rights --config ")' unit.json
    jq -e '.DynamicUser == true and .NoNewPrivileges == true and .ProtectSystem == "strict" and .PrivateTmp == true' unit.json
    jq -e '.LoadCredential | sort == ["admin-password:/run/secrets/admin-password","cert:/run/secrets/cert.pem","key:/run/secrets/key.pem","tokens:/run/secrets/tokens"]' unit.json
    jq -e '.environment.XMPP_ADMIN_PASSWORD_FILE == "%d/admin-password"' unit.json
    jq -e '.wantedBy == ["multi-user.target"] and (.after | index("network-online.target"))' unit.json
    touch $out
  '';
  # The binary must accept the file the module writes: its parser refuses unknown keys. The password is missing, so the
  # run stops right after the settings parse, and the error must not be about the settings.
  rights-settings = pkgs.runCommand "xmpp-agent-rights-settings" { } ''
    ! ${package}/bin/xmpp-agent-rights --config ${settings} 2> err
    cat err
    ! grep -q -e 'settings' -e 'cannot read' err
    touch $out
  '';
}
