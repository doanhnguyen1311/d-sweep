# DSweep

DSweep is a native Linux disk-cleanup application written in Rust. It scans
large directory trees, explains what is consuming storage, and moves only
user-selected files to the desktop Trash.

Version 0.3.1 supports Wayland with an X11 fallback.

## Features

- Finds large, hidden, cache, and log files.
- Sorts results by size and provides text search and category filters.
- Runs in single-threaded or multithreaded mode.
- Detects rotational HDD mounts before scanning. Include or skip them explicitly.
- Excludes virtual system filesystems, Trash contents, symbolic links, and
  user-rejected HDD mounts.
- Moves selected files to Trash after confirmation; it does not permanently
  delete files.
- Revalidates file identity and scan-root containment before every Trash action.
- Offers optional AI-assisted cleanup advice using an OpenAI-compatible endpoint.
- Checks for release updates and verifies package checksums before
  installation.

## Privacy and safety

DSweep scans locally. A normal scan does not upload paths, metadata, or file
contents.

The optional **Ask AI** action sends metadata only:

- Path
- Size
- DSweep category
- Modified timestamp

If files are selected, DSweep sends at most 100 selected entries. Otherwise, it
sends the top currently visible entries. File contents are never read or sent
to the AI provider. AI advice is informational: it never selects, trashes, or
deletes a file automatically.

DSweep does not require root access for normal use. Linux file permissions still
apply. Review every selected path before moving it to Trash.

## AI setup

Open the AI settings in DSweep and provide:

- **Base URL / proxy**: an OpenAI-compatible API base URL.
- **Model**: the model identifier accepted by that provider.
- **API Key**: the provider credential.

The API key is stored only in the operating-system keyring and is bound to the
configured provider URL, preventing reuse with another endpoint. The Base URL
and model are stored in:

```text
~/.config/dsweep/ai.json
```

DSweep creates that configuration file with mode `0600`. AI is optional; the
scanner and Trash workflow work without it.

## Updates

At startup, DSweep checks the public GitHub releases page for a newer version.
It does not download an update until the user confirms.

After confirmation, DSweep:

1. Downloads the versioned `.deb` and matching `.sha256` release assets.
2. Verifies the exact SHA-256 checksum.
3. Requests system authorization through `pkexec`.
4. Installs the verified package with `apt-get`.

Cancelling any prompt leaves the installed version unchanged.

The updater trusts HTTPS GitHub releases published by this repository. SHA-256
detects corruption or mismatched assets; it does not protect against a
compromised GitHub publisher account. High-assurance environments should review
the source and package before installation.

## Requirements

- Linux amd64 (x86_64).
- glibc 2.35 or newer; Ubuntu 22.04+ or Debian 12+ is recommended.
- A Wayland or X11 desktop.
- A Secret Service-compatible OS keyring for storing an AI API key.
- `pkexec` and `apt-get` for the optional in-app updater.

## Install the latest release

Install with one command:

```bash
curl -fsSL https://raw.githubusercontent.com/doanhnguyen1311/d-sweep/main/install.sh | sh
```

For inspection before execution, download the installer first:

```bash
curl --fail --location --show-error \
  --output dsweep-install.sh \
  https://raw.githubusercontent.com/doanhnguyen1311/d-sweep/main/install.sh
less dsweep-install.sh
sh dsweep-install.sh
```

The installer resolves the latest GitHub release, downloads
`dsweep_<version>_amd64.deb` and its checksum, verifies SHA-256, then uses
`apt-get`. It invokes `sudo` only for the installation step when the current
user is not root.

For a local package:

```bash
sudo apt-get install ./dsweep_0.3.1_amd64.deb
```

## Use

1. Start **DSweep** from the application menu or run `dsweep`.
2. Choose a directory and select single-threaded or multithreaded scanning.
3. Start the scan. If HDD mounts are detected, explicitly include or skip them.
   Skipping an HDD that contains the selected root cancels the scan.
4. Search or filter the size-ranked results.
5. Optionally select entries and request AI advice.
6. Review files, select the intended entries, and move them to Trash.

## Build from source

Install Rust stable and the Linux development libraries:

```bash
sudo apt-get install build-essential pkg-config libwayland-dev \
  libxkbcommon-dev libx11-dev libxcb1-dev libgl1-mesa-dev
```

Build and run:

```bash
cargo build --locked --release
cargo run --release
```

Run all checks:

```bash
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --locked
```

## Build the Debian package

`dpkg-deb` and `sha256sum` are required:

```bash
./scripts/build-deb.sh
```

Artifacts:

```text
dist/dsweep_0.3.1_amd64.deb
dist/dsweep_0.3.1_amd64.deb.sha256
```

The checksum file contains a portable relative filename suitable for
`sha256sum -c`.

## Uninstall

```bash
sudo apt-get remove dsweep
```

## License

MIT. See [LICENSE](LICENSE).
