# The NixOS module of xmpp-agent. It runs nothing by itself: a host enables it. The password reaches the unit as a systemd credential.
{ self }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.xmpp-agent;
  shared = import ./agent-options.nix { inherit lib self; };
  inherit (lib) mkOption types;
  # %d is the credentials directory: systemd copies the file there with mode 0400, owned by the service user.
  credentialsDirectory = "/run/credentials/xmpp-agent.service";
  directoryOf = path: builtins.dirOf path;
in
{
  options.services.xmpp-agent = shared.options pkgs // {
    user = mkOption {
      type = types.nullOr types.str;
      default = null;
      description = ''
        An existing user to run as. A transient user (DynamicUser) when null; its home is the state directory `/var/lib/xmpp-agent`,
        where the agent's model login lives.
      '';
    };

    settings = mkOption {
      type = types.attrs;
      readOnly = true;
      internal = true;
      description = "The agent.toml as data. The password path points into the unit's credentials directory.";
      default = shared.settings cfg "${credentialsDirectory}/password";
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = shared.assertions cfg;

    systemd.services.xmpp-agent = {
      description = "xmpp-agent, a chat client for a coding agent";
      wantedBy = [ "multi-user.target" ];
      wants = [ "network-online.target" ];
      after = [ "network-online.target" ];
      environment.HOME = lib.mkIf (cfg.user == null) "/var/lib/xmpp-agent";
      serviceConfig = {
        ExecStart = "${lib.getExe cfg.package} --config ${
          (pkgs.formats.toml { }).generate "agent.toml" cfg.settings
        }";
        LoadCredential = [ "password:${cfg.passwordFile}" ];
        Restart = "on-failure";
        RestartSec = "5s";
        NoNewPrivileges = true;
        ProtectSystem = "strict";
        ProtectHome = lib.mkIf (cfg.user == null) true;
        # The agent writes in its working directory and its log; nothing else is writable.
        ReadWritePaths = [
          cfg.cwd
        ]
        ++ lib.optional (cfg.logPath != null) (directoryOf cfg.logPath);
        PrivateTmp = true;
        PrivateDevices = true;
        ProtectKernelTunables = true;
        ProtectKernelModules = true;
        ProtectControlGroups = true;
        RestrictAddressFamilies = [
          "AF_INET"
          "AF_INET6"
          "AF_UNIX"
        ];
        RestrictNamespaces = true;
        LockPersonality = true;
        SystemCallArchitectures = "native";
        CapabilityBoundingSet = "";
      }
      // (
        if cfg.user == null then
          {
            DynamicUser = true;
            StateDirectory = "xmpp-agent";
          }
        else
          {
            DynamicUser = false;
            User = cfg.user;
          }
      );
    };
  };
}
