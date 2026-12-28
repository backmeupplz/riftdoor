{
  description = "Riftdoor: a post-quantum private network for all your devices";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      lib = nixpkgs.lib;
      each = systems: f: lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
      linux = [ "x86_64-linux" "aarch64-linux" ];
      riftdoor = pkgs: pkgs.rustPlatform.buildRustPackage {
        pname = "riftdoor";
        version = (lib.importTOML ./Cargo.toml).package.version;
        src = self;
        cargoLock.lockFile = ./Cargo.lock;
        nativeBuildInputs = [ pkgs.pkg-config ];
        buildInputs = [ pkgs.sqlite ]; # Nix has every program use its own
        doCheck = false; # CI runs the tests
        postInstall = lib.optionalString pkgs.stdenv.isLinux ''
          install -Dm644 packaging/riftdoor.service -t $out/lib/systemd/system
          substituteInPlace $out/lib/systemd/system/riftdoor.service --replace-fail /usr/bin/riftdoor $out/bin/riftdoor
        '';
        meta = {
          description = "Post-quantum private network for all your devices";
          homepage = "https://riftdoor.com";
          license = lib.licenses.mit;
          mainProgram = "riftdoor";
        };
      };
    in
    {
      packages = each (linux ++ [ "aarch64-darwin" ]) (pkgs: { default = riftdoor pkgs; });

      # `services.riftdoor.enable = true;`, then `sudo riftdoor signup` or `login`, which the service picks up by itself.
      nixosModules.default = { config, lib, pkgs, ... }: {
        options.services.riftdoor.enable = lib.mkEnableOption "Riftdoor, a private network for all your devices";
        config = lib.mkIf config.services.riftdoor.enable {
          environment.systemPackages = [ (riftdoor pkgs) ];
          environment.etc.hosts.mode = "0644"; # a file of its own, not a link into the store: devices' names go there
          networking.firewall.checkReversePath = lib.mkDefault "loose"; # the strict check drops what comes back through an exit
          systemd.packages = [ (riftdoor pkgs) ];
          systemd.services.riftdoor = {
            wantedBy = [ "multi-user.target" ];
            path = [ pkgs.iproute2 pkgs.iptables ];
          };
        };
      };

      # Two virtual machines that find each other by name, and one as the other's exit.
      checks = each linux (pkgs: {
        module = pkgs.testers.runNixOSTest {
          name = "riftdoor";
          nodes = lib.genAttrs [ "a" "b" ] (_: {
            imports = [ self.nixosModules.default ];
            services.riftdoor.enable = true;
            networking.firewall.allowedTCPPorts = [ 8080 ];
          });
          testScript = ''
            start_all()
            for m in a, b:
                m.wait_for_unit("multi-user.target")
            a.succeed("systemd-run --working-directory=/tmp riftdoor serve")
            a.wait_for_open_port(8080)
            # The server is somewhere on the internet: neither its address nor a's other one is on b's network.
            a.succeed("ip addr add 203.0.113.1/32 dev lo; ip addr add 203.0.113.2/32 dev lo")
            b.succeed("ip route add default via 192.168.1.1 metric 1")
            for m, how in (a, "signup"), (b, "login"):
                m.succeed(f"echo correct-horse-battery | RIFTDOOR_INSECURE=1 riftdoor {how} me@example.com --server http://203.0.113.2:8080")
            b.wait_until_succeeds("ping -c1 -W1 a.rift", timeout=60)
            a.succeed("riftdoor offer-exit on")
            b.wait_until_succeeds("riftdoor exit a", timeout=60)
            b.wait_until_succeeds("ip rule | grep 5101 && ping -c1 -W1 203.0.113.1", timeout=60)
            b.succeed("sleep 5") # by now it knows if the server's answers get through beside the tunnel
            b.wait_until_succeeds("riftdoor status | grep 'this device'", timeout=60)
            assert "Nix manages" in b.fail("riftdoor install 2>&1")
          '';
        };
      });
    };
}
