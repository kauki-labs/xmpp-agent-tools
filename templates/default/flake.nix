{
  description = "A host that runs xmpp-agent, on NixOS and on macOS (nix-darwin)";

  inputs = {
    # nixpkgs and nix-darwin must be on the same release: nix-darwin refuses a mismatch. Move both together.
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.11";
    xmpp-agent-tools.url = "github:kauki-labs/xmpp-agent-tools";
    nix-darwin.url = "github:nix-darwin/nix-darwin/nix-darwin-26.11";
    nix-darwin.inputs.nixpkgs.follows = "nixpkgs";
  };

  outputs =
    {
      nixpkgs,
      nix-darwin,
      xmpp-agent-tools,
      ...
    }:
    {
      # NixOS: a hardened systemd unit. The boot and file system lines are placeholders: replace them with your hardware configuration.
      nixosConfigurations.example = nixpkgs.lib.nixosSystem {
        system = "x86_64-linux";
        modules = [
          xmpp-agent-tools.nixosModules.default
          {
            services.xmpp-agent = {
              enable = true;
              jid = "agent@chat.example.org";
              # A file you create out of band, outside the Nix store; the unit loads it as a credential.
              passwordFile = "/run/secrets/xmpp-agent-password";
              allowed = [ "alice@chat.example.org" ];
              approvers = [ "alice@chat.example.org" ];
              cwd = "/var/lib/xmpp-agent/work";
              logPath = "/var/log/xmpp-agent/agent.log";
            };
            boot.loader.grub.devices = [ "nodev" ];
            fileSystems."/" = {
              device = "/dev/disk/by-label/nixos";
              fsType = "ext4";
            };
            system.stateVersion = "25.11";
          }
        ];
      };

      # macOS: a launchd user agent that runs as the logged-in user.
      darwinConfigurations.example = nix-darwin.lib.darwinSystem {
        # Use "x86_64-darwin" on an Intel Mac.
        system = "aarch64-darwin";
        modules = [
          xmpp-agent-tools.darwinModules.default
          {
            services.xmpp-agent = {
              enable = true;
              jid = "agent@chat.example.org";
              passwordFile = "/Users/user/.config/xmpp-agent/password";
              allowed = [ "alice@chat.example.org" ];
              approvers = [ "alice@chat.example.org" ];
              cwd = "/Users/user/work";
              logPath = "/Users/user/Library/Logs/xmpp-agent.log";
            };
            system.primaryUser = "user";
            system.stateVersion = 6;
          }
        ];
      };
    };
}
