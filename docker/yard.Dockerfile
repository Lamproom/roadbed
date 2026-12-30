# Builder image for Roadbed (Niri 26.12 fork + Lamproom crates).
# Based on Ubuntu 24.04 (glibc 2.39) with libdisplay-info 0.4.0 built from
# its pinned tag to match the libdisplay-info 0.4.0 crate and Arch runtime.
FROM ubuntu:24.04

ENV DEBIAN_FRONTEND=noninteractive

RUN apt-get update && apt-get install -y --no-install-recommends \
      build-essential \
      pkg-config \
      git \
      curl \
      ca-certificates \
      python3 \
      procps \
      meson \
      ninja-build \
      hwdata \
      clang \
      libclang-dev \
      lld \
      llvm \
      libwayland-dev \
      wayland-protocols \
      libdbus-1-dev \
      libudev-dev \
      libgbm-dev \
      libinput-dev \
      libseat-dev \
      libpango1.0-dev \
      libcairo2-dev \
      libpixman-1-dev \
      libsystemd-dev \
      libpipewire-0.3-dev \
      libspa-0.2-dev \
      libxkbcommon-dev \
      libegl-dev \
      libdrm-dev \
      libglib2.0-dev \
      libgtk-4-dev \
      libadwaita-1-dev \
    && rm -rf /var/lib/apt/lists/*

# Ubuntu 24.04 ships libdisplay-info 0.1.1; build 0.4.0 once from source.
RUN set -eux; \
    src=/tmp/libdisplay-info; \
    git init -q "$src"; \
    cd "$src"; \
    git fetch -q --depth 1 https://gitlab.freedesktop.org/emersion/libdisplay-info.git refs/tags/0.4.0; \
    git checkout -q FETCH_HEAD; \
    test "$(git rev-parse HEAD)" = "c67a3e9bedb05ab61c7443704a1a107e76254595"; \
    meson setup build --prefix=/usr/local --buildtype=release -Dtests=disabled; \
    ninja -C build; \
    ninja -C build install; \
    ldconfig; \
    rm -rf "$src"

ENV PKG_CONFIG_PATH=/usr/local/lib/x86_64-linux-gnu/pkgconfig:/usr/local/lib/pkgconfig
ENV LD_LIBRARY_PATH=/usr/local/lib/x86_64-linux-gnu:/usr/local/lib
ENV RUSTUP_HOME=/usr/local/rustup
ENV PATH=/usr/local/cargo/bin:$PATH

RUN set -eux; \
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
      | CARGO_HOME=/usr/local/cargo sh -s -- -y --no-modify-path --profile minimal \
          --default-toolchain 1.101.0 --component clippy,rustfmt; \
    curl -sSfL https://github.com/EmbarkStudios/cargo-deny/releases/download/0.22.3/cargo-deny-0.22.3-x86_64-unknown-linux-musl.tar.gz \
      | tar -xz --strip-components=1 -C /usr/local/cargo/bin cargo-deny-0.22.3-x86_64-unknown-linux-musl/cargo-deny; \
    chmod -R a+rX /usr/local/rustup /usr/local/cargo; \
    rustc --version; cargo clippy --version; cargo deny --version

RUN set -eux; \
    chmod g+w /etc/passwd; \
    printf '%s\n' '#!/bin/sh' \
      'if ! getent passwd "$(id -u)" >/dev/null 2>&1 && [ -w /etc/passwd ]; then' \
      '  echo "yard:x:$(id -u):$(id -g)::${HOME:-/tmp}:/bin/sh" >>/etc/passwd' \
      'fi' \
      'exec "$@"' >/usr/local/bin/yard-entry; \
    chmod 755 /usr/local/bin/yard-entry
ENTRYPOINT ["/usr/local/bin/yard-entry"]

ENV LAMPROOM_BUILDER=ubuntu-24.04
ENV CARGO_HOME=/src/.yard-cargo
