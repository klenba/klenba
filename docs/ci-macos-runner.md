# The macOS CI runner

Two jobs in `.forgejo/workflows/ci.yml` run on an Apple-silicon Mac: `test-macos` runs
the whole test suite, and `build-macos` builds the client for macOS, which a release
publishes (`packaging/build-macos.sh`). They need a Forgejo runner on that Mac, in **host mode** (jobs run
directly on macOS, not in a container), with the label `macos-arm64`. This is how the
project's runner is set up.

Host mode runs whatever a workflow says, as the runner's user, on that Mac. Only use it
for repositories whose workflows you trust (see [Who can run jobs](#who-can-run-jobs)).

## 1. Install

```sh
xcode-select --install
brew install forgejo-runner node
```

`build-macos` needs Xcode's command line tools, for `lipo` and `codesign`. Homebrew asks
for them when it installs, so they are usually there already.

`node` is needed by actions such as `actions/checkout`. Check where the runner landed
(`/opt/homebrew/bin/forgejo-runner` on Apple silicon):

```sh
which forgejo-runner
```

## 2. Register the runner in Forgejo

In Forgejo, add a runner to the organization (or the repository): **Settings → Actions →
Runners → Create new runner**. Forgejo shows a UUID and a token and suggests a
`forgejo-runner daemon` command. There is no `.runner` file and no `register` step in this
flow: the daemon is given everything on its command line.

Keep the token out of the command line and out of shell history: save it in a file only
root can read.

```sh
sudo mkdir -p /var/forgejo-runner
sudo sh -c 'umask 077; cat > /var/forgejo-runner/runner-token'   # paste the token, then Ctrl-D
```

The command the daemon runs, with your forge's address and the UUID Forgejo showed:

```sh
forgejo-runner daemon \
  --url https://git.example.org/ \
  --uuid 00000000-0000-0000-0000-000000000000 \
  --token-url file:///var/forgejo-runner/runner-token \
  --label macos-arm64:host
```

`macos-arm64:host` names the label the workflow asks for (`runs-on: macos-arm64`) and says
jobs with it run on the host.

## 3. Run it as a root LaunchDaemon

The runner has to reach the forge over the local network. macOS's **Local Network privacy**
blocks that for background processes that cannot show a permission prompt: as a
LaunchAgent, and as a LaunchDaemon with a `UserName`, the runner fails with
`no route to host`. As a LaunchDaemon running as root (no `UserName` key) it works.

Because root's own home is the system's, the runner gets a home of its own for its caches
and Rust installation. Create `/Library/LaunchDaemons/dev.example.forgejo-runner.plist`:

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>dev.example.forgejo-runner</string>
  <key>ProgramArguments</key>
  <array>
    <string>/opt/homebrew/bin/forgejo-runner</string>
    <string>daemon</string>
    <string>--url</string>
    <string>https://git.example.org/</string>
    <string>--uuid</string>
    <string>00000000-0000-0000-0000-000000000000</string>
    <string>--token-url</string>
    <string>file:///var/forgejo-runner/runner-token</string>
    <string>--label</string>
    <string>macos-arm64:host</string>
  </array>
  <key>WorkingDirectory</key>
  <string>/var/forgejo-runner</string>
  <key>EnvironmentVariables</key>
  <dict>
    <key>HOME</key>
    <string>/var/forgejo-runner</string>
    <key>CARGO_HOME</key>
    <string>/var/forgejo-runner/.cargo</string>
    <key>RUSTUP_HOME</key>
    <string>/var/forgejo-runner/.rustup</string>
    <key>PATH</key>
    <string>/var/forgejo-runner/.cargo/bin:/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin</string>
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>StandardOutPath</key>
  <string>/var/forgejo-runner/runner.log</string>
  <key>StandardErrorPath</key>
  <string>/var/forgejo-runner/runner.log</string>
</dict>
</plist>
```

To change one argument later, replace the whole array: `plutil -replace
ProgramArguments.0 …` inserts rather than replaces.

```sh
sudo plutil -replace ProgramArguments -json '["/opt/homebrew/bin/forgejo-runner","daemon","--url","https://git.example.org/","--uuid","…","--token-url","file:///var/forgejo-runner/runner-token","--label","macos-arm64:host"]' /Library/LaunchDaemons/dev.example.forgejo-runner.plist
```

## 4. Rust for the runner

Install rustup into the runner's home, as root, so jobs never touch your own toolchain:

```sh
sudo env HOME=/var/forgejo-runner CARGO_HOME=/var/forgejo-runner/.cargo \
  RUSTUP_HOME=/var/forgejo-runner/.rustup \
  sh -c 'curl --proto "=https" --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --no-modify-path --default-toolchain none'
```

The jobs install the toolchain `rust-toolchain.toml` pins (`rustup toolchain install`),
and `build-macos` adds the targets `aarch64-apple-darwin` and `x86_64-apple-darwin` to
it. They keep their build output in `/var/forgejo-runner/target/klenba` and
`/var/forgejo-runner/target/klenba-release`, so later runs rebuild only what changed.

## 5. Start it

```sh
sudo launchctl bootstrap system /Library/LaunchDaemons/dev.example.forgejo-runner.plist
sudo launchctl print system/dev.example.forgejo-runner | grep -E 'state|last exit'
tail -f /var/forgejo-runner/runner.log
```

The runner shows as online under the organization's runners. After editing the plist:

```sh
sudo launchctl bootout system/dev.example.forgejo-runner
sudo launchctl bootstrap system /Library/LaunchDaemons/dev.example.forgejo-runner.plist
```

- `last exit code = 78: EX_CONFIG`: the arguments are wrong (the log shows the help text).
- `0 server connections configured`: the daemon was started without `--url`/`--uuid`.
- `no route to host`: it is not running as root (see step 3).
- `Cannot find: node in PATH` (in `actions/checkout`): launchd starts daemons with a bare
  `PATH` (`/usr/bin:/bin:/usr/sbin:/sbin`), and jobs inherit it. Set `PATH` in the plist's
  `EnvironmentVariables` as above, including `/opt/homebrew/bin`, then restart the daemon.

## Who can run jobs

Host mode gives every job the runner's powers on the Mac, and this runner runs as root.

- Register it for the `klenba` organization or repository only, never for the whole
  instance.
- Don't let workflows from forks or from people outside the organization run on it: keep
  pull requests from forks without access to runners (Forgejo's default), and only give
  write access to people you trust.
- Keep the token file readable by root only, and revoke the runner in Forgejo if the Mac
  is lost.

Tests that need a system keychain skip themselves on this runner, as they do in the Linux
container: a root LaunchDaemon has no login keychain.
