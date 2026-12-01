# NMOS Viewer

A graphical debugging tool for AMWA NMOS devices and registries. Using Rust and egui; 99.99% LLM-written.

It browses the **IS-04** (Node / Query API), **IS-05** (Connection API) and
**IS-08** (Channel Mapping API) of a device as a lazily loaded tree, in the
spirit of an NMOS explorer / Ember+ viewer.

## Features

- **Endpoint tree**: enter a URL (`host:port`, `http://host:port` or any
  `…/x-nmos/…` URL). The tree is walked automatically. Every NMOS URL ending in
  `/` is expandable, and IS-04 collections show their resources with labels.
- **Control discovery**: IS-05 / IS-08 endpoints advertised in IS-04
  `devices[].controls` on another host or port are added as roots on their own.
- **Properties**: a collapsible JSON property tree. IDs of known resources
  become links (`→ TX Mic Sender`) and URLs can be opened in the console.
- **Table view** for IS-04 collections (label, format, transport, device,
  subscription state, …).
- **IS-05 Connection**: staged vs. active parameters with diff highlighting and
  constraints, Enable / Disable / Activate / Disconnect buttons,
  *Connect to sender* (fetches the SDP from IS-05 `transportfile` or IS-04
  `manifest_href`, then PATCHes the receiver), and a raw PATCH JSON editor
  with templates.
- **IS-08 Channel Map**: a crosspoint matrix (output channels × input channels)
  that honours `routable_inputs`. Changes are activated immediately, or batched
  and activated together.
- **Request log** with every HTTP exchange (status, timing, headers, bodies),
  and a **console** for any GET/POST/PUT/PATCH/DELETE.
- **Built for large systems**: tested with 20 000 senders + 20 000 receivers
  (120 000 tree nodes). HTTP runs on tokio + reqwest with a bounded request
  queue (*Concurrent requests* in Settings, default 8; queued requests can be
  cancelled from the status bar). IS-04 Query API paging is followed
  automatically, and the pages are merged into one collection. Listings above
  a configurable size are not auto-walked; their entries load on demand. The
  tree, tables, sender picker and large JSON arrays are virtualised or chunked,
  so only visible rows are laid out.
- HTTPS (rustls), optionally accepting self-signed certificates.
- Optional alphanumeric sorting (`A→Z` toggle; natural order, so `in2` < `in10`).
- Auto refresh, adjustable timeout, and persistent connections and recent URLs.

## Usage

```sh
cargo run --release -- 192.168.1.10:8080      # URLs on the command line are optional
```

Right-click a tree node to refresh it, load its whole subtree, copy its URL or
ID, open it in the console, or remove a root.

## Building for Windows (cross compile from Linux)

Uses cargo's built-in `--target` support with the MinGW-w64 toolchain. The
settings live in `.cargo/config.toml`.

```sh
rustup target add x86_64-pc-windows-gnu
sudo apt install gcc-mingw-w64-x86-64        # Debian / Ubuntu (Fedora: mingw64-gcc)

cargo build-windows                           # = cargo build --release --target x86_64-pc-windows-gnu
# → target/x86_64-pc-windows-gnu/release/nmos-viewer.exe
```

The `.exe` is self-contained: the C runtime is linked statically, so no
MinGW DLLs need to be copied alongside it. Release builds open no console
window. With Wine installed, `cargo run-windows -- <url>` starts it directly
on Linux.

## Testing without hardware

`tools/mock_nmos.py` (Python stdlib only) simulates a node with one audio
sender, one receiver and an IS-08 channel mapper. IS-05 and IS-08 run on a
second port and are only advertised through device controls:

```sh
python3 tools/mock_nmos.py &
cargo run -- 127.0.0.1:12345
```

The mock also serves a paged IS-04 Query API on port 12347. To simulate a
huge device / registry, add `MOCK_SCALE` extra senders and receivers:

```sh
MOCK_SCALE=20000 python3 tools/mock_nmos.py &
cargo run --release -- 127.0.0.1:12345 127.0.0.1:12347
# HTTP / paging and headless frame-time checks against the running mock:
MOCK_SCALE=20000 cargo test --release -- --ignored --nocapture
```

To stress-test the IS-08 matrix, add a large block of I/O, for example
128 × 128 channels:

```sh
MOCK_IS08=16x8,16x8 python3 tools/mock_nmos.py   # <inputs>x<channels>,<outputs>x<channels>
```
