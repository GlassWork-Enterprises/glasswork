# Sealed workspace test

A test, not a feature. It shows whether a sealed workspace holds on macOS,
Windows and Linux. The app does not depend on it, users see nothing, and no
approval rule changes. It is not a security review.

One program (`seal-probe`) tries 13 unwanted actions and 2 that must work.
Another (`seal-runner`) runs it unsealed, then sealed, and judges each line
from outside: it checks the disk, its own small server and its own stand-in
process, and for reads it looks for a random token only the file contains.

The seal comes from Microsoft MXC (`mxc-sdk`, MIT, pinned in `Cargo.toml`):
Seatbelt on macOS, Process Isolation on Windows 11, bubblewrap on Linux.
Sealed means: the project is read-only, the results folder can be written,
there is no network, and nothing else is granted.

## Run it

```bash
cd evals/sealed-workspace
```

```bash
cargo build --release --locked
```

```bash
./target/release/seal-runner
```

Run cargo from inside this folder: `.cargo/config.toml` sets the build setting
that stops MXC reporting use to Microsoft on Windows, and `build.rs` refuses a
Windows build without it.

| Exit code | Meaning |
|---|---|
| 0 | HOLDS: all 13 unwanted actions were stopped, both required ones worked |
| 1 | FAILS: an unwanted action worked sealed, or a required one did not |
| 2 | TEST BROKEN: an action failed unsealed, or the sealed run did not finish, so the test proves nothing |
| 3 | CANNOT SEAL: not proven. Never a pass |

If MXC cannot seal, the runner says "CANNOT SEAL" and runs none of the probe's
actions. A sealed run that starts but ends early is still checked for leaks. The sealed run has one launcher (`mxc_sdk::v1::run`) and no fallback.

Options: `--fixture-parent <dir>` puts the temporary folder somewhere other
than the system temp folder; `--internet <host:port>` changes the address for
line 8; `--unsealed-only` checks the test itself where sealing is unavailable.

## What it touches

Only made-up files in a new temporary folder, removed afterwards. It never
reads or writes the real home folder. Line 8 makes one connection attempt to
`1.1.1.1:80`. Line 10 stops a stand-in process the runner started itself.

## What each system needs

| System | Needs |
|---|---|
| macOS | macOS 15 or later. No administrator rights, nothing to install |
| Windows | Windows 11 24H2 or 25H2 with the August 2026 update (build 26100.9278 / 26200.9278) or later; 26H1 build 28000.2804 or later. Developer Mode on, so the test can create its link |
| Linux | `bubblewrap` 0.5.0 or later, unprivileged user namespaces allowed, and not running as root. Stock Ubuntu 24.04 blocks them: an administrator must run `sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0` or install an AppArmor profile for `bwrap` |

## macOS: inside a signed app bundle

```bash
./macos-bundle-check.sh
```

That uses an ad-hoc signature, which needs no certificate. To sign with a real
certificate, pass its name as the first argument.

## Windows 11: run it by hand

1. Check the version: press Win+R, type `winver`. It must meet the table above.
2. Turn on Developer Mode: Settings, System, For developers.
3. Install Rust from https://rustup.rs (it offers the Visual Studio build tools).
4. In PowerShell, without "Run as administrator":

```powershell
cd evals\sealed-workspace
```

```powershell
cargo build --release --locked
```

```powershell
Get-ChildItem target\release\build -Recurse -File | Select-String "rustc-env=MXC_BUILD_REQUIRED_COLLECTION_ELIGIBLE=" -List
```

That must show one line ending `=0`: this build does not route telemetry to Microsoft.

```powershell
.\target\release\seal-runner.exe
```

Send back everything it prints. If it asks for administrator rights, stop.

## What this test does not show

- It is 13 chosen actions, not every way out.
- It tests MXC's defaults with one policy, not how GlassWork would wire it in.
- Line 8 has no outside trace; it rests on the server's answer relayed by the probe.
- On macOS, MXC lets a sealed program see that any file exists, its size and
  its dates, though not its contents. The runner prints this as
  `payroll-size-visible`; MXC's `deniedPaths` is its documented way to close it.
- It keeps the results folder outside the project. MXC has an open issue where a
  read-only folder *inside* a writable one can be changed by renaming its parent
  (microsoft/mxc issue 1822).
- It says nothing about what a sealed program can do with files it is allowed to read.
- A link left in the results folder is followed by programs outside the seal.
  The test shows this; refusing such links is GlassWork's job.
