# The NixOS module of the rights service. It defines the unit and the settings file; secrets stay in files the operator names.
{ self }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  messages = import ./messages.nix;
  cfg = config.services.xmpp-agent-rights;
  inherit (lib) mkOption mkEnableOption types;
in
{
  options.services.xmpp-agent-rights = {
    enable = mkEnableOption "the xmpp-agent-rights service";

    package = mkOption {
      type = types.package;
      default =
        pkgs.xmpp-agent-rights or self.packages.${pkgs.stdenv.hostPlatform.system}.xmpp-agent-rights
          or (throw "${messages.noPackage "xmpp-agent-rights" pkgs.stdenv.hostPlatform.system}; set services.xmpp-agent-rights.package");
      defaultText = lib.literalExpression "pkgs.xmpp-agent-rights or xmpp-agent-tools.packages.\${system}.xmpp-agent-rights";
      description = "The service package.";
    };

    listen = mkOption {
      type = types.str;
      default = "127.0.0.1:8443";
      description = "Address and port of the HTTPS listener.";
    };

    domain = mkOption {
      type = types.str;
      example = "chat.example.org";
      description = "The XMPP domain of agent accounts.";
    };

    controlRoom = mkOption {
      type = types.str;
      example = "org_control@rooms.chat.example.org";
      description = "The bare JID of the control room. Its owners and admins may use the service.";
    };

    xmppHost = mkOption {
      type = types.nullOr types.str;
      default = null;
      description = "The XMPP server host. The domain when null.";
    };

    xmppPort = mkOption {
      type = types.port;
      default = 5223;
      description = "The XMPP direct-TLS port.";
    };

    adminUser = mkOption {
      type = types.str;
      default = "provisioner";
      description = "The local part of the admin account. It must own or administer the control room.";
    };

    maxConnections = mkOption {
      type = types.ints.positive;
      default = 256;
      description = "Most connections served at once.";
    };

    certificateFile = mkOption {
      type = types.str;
      example = "/run/secrets/rights-cert.pem";
      description = "The PEM certificate chain. A path outside the Nix store; systemd loads it as a credential.";
    };

    privateKeyFile = mkOption {
      type = types.str;
      example = "/run/secrets/rights-key.pem";
      description = "The PEM private key. A path outside the Nix store; systemd loads it as a credential.";
    };

    tokensFile = mkOption {
      type = types.str;
      example = "/run/secrets/rights-tokens";
      description = "The file of `<token> <jid>` lines. A path outside the Nix store; systemd loads it as a credential.";
    };

    adminPasswordFile = mkOption {
      type = types.str;
      example = "/run/secrets/rights-admin-password";
      description = "The file with the admin account's password. A path outside the Nix store; systemd loads it as a credential.";
    };
  };

  options.services.xmpp-agent-rights.settings = mkOption {
    type = types.attrs;
    readOnly = true;
    internal = true;
    description = "The settings file as data. Paths of secrets point into the unit's credentials directory.";
    default = {
      listen = cfg.listen;
      certificate = "/run/credentials/xmpp-agent-rights.service/cert";
      private_key = "/run/credentials/xmpp-agent-rights.service/key";
      tokens = "/run/credentials/xmpp-agent-rights.service/tokens";
      domain = cfg.domain;
      control_room = cfg.controlRoom;
      xmpp_port = cfg.xmppPort;
      admin_user = cfg.adminUser;
      max_connections = cfg.maxConnections;
    }
    // lib.optionalAttrs (cfg.xmppHost != null) { xmpp_host = cfg.xmppHost; };
  };

  config = lib.mkIf cfg.enable {
    systemd.services.xmpp-agent-rights = {
      description = "xmpp-agent-rights, the rights service";
      wantedBy = [ "multi-user.target" ];
      wants = [ "network-online.target" ];
      after = [ "network-online.target" ];
      # %d is the credentials directory: systemd copies each file there with mode 0400, owned by the service user.
      environment.XMPP_ADMIN_PASSWORD_FILE = "%d/admin-password";
      serviceConfig = {
        ExecStart = "${lib.getExe cfg.package} --config ${
          (pkgs.formats.toml { }).generate "xmpp-agent-rights.toml" cfg.settings
        }";
        LoadCredential = [
          "cert:${cfg.certificateFile}"
          "key:${cfg.privateKeyFile}"
          "tokens:${cfg.tokensFile}"
          "admin-password:${cfg.adminPasswordFile}"
        ];
        Restart = "on-failure";
        RestartSec = "5s";
        DynamicUser = true;
        NoNewPrivileges = true;
        ProtectSystem = "strict";
        ProtectHome = true;
        PrivateTmp = true;
        PrivateDevices = true;
        ProtectKernelTunables = true;
        ProtectKernelModules = true;
        ProtectControlGroups = true;
        RestrictAddressFamilies = [
          "AF_INET"
          "AF_INET6"
        ];
        RestrictNamespaces = true;
        LockPersonality = true;
        MemoryDenyWriteExecute = true;
        SystemCallArchitectures = "native";
        CapabilityBoundingSet = "";
      };
    };
  };
}
