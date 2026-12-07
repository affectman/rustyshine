# Linux image for building and testing the host from Windows:
#
#   docker build -t rustyshine-builder:local -f scripts/release/linux-builder.Dockerfile scripts/release
#
# Ubuntu 24.04 matches the ubuntu-24.04 runner of .github/workflows/check.yml: the same
# GStreamer, PyGObject and FFmpeg the Linux host and its Python tests run against.
# The aarch64 cross toolchain builds test binaries that run under QEMU in an arm64
# container, which is how the NEON code paths are tested without ARM hardware.
FROM ubuntu:24.04

ARG RUST_TOOLCHAIN=1.100.0
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates curl git bash tar xz-utils build-essential cmake ninja-build pkg-config \
        clang libclang-dev nodejs npm \
        gcc-aarch64-linux-gnu g++-aarch64-linux-gnu libc6-dev-arm64-cross \
        python3 python3-av python3-numpy python3-cryptography python3-gi python3-gst-1.0 \
        gir1.2-gstreamer-1.0 gir1.2-gst-plugins-base-1.0 gstreamer1.0-tools \
        gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-plugins-bad \
        gstreamer1.0-pulseaudio pulseaudio pulseaudio-utils ffmpeg \
    && rm -rf /var/lib/apt/lists/*
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
        | sh -s -- -y --profile minimal --default-toolchain "$RUST_TOOLCHAIN" \
            --component clippy,rustfmt --target aarch64-unknown-linux-gnu
ENV PATH=/root/.cargo/bin:$PATH \
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
    CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc \
    CXX_aarch64_unknown_linux_gnu=aarch64-linux-gnu-g++ \
    AR_aarch64_unknown_linux_gnu=aarch64-linux-gnu-ar
WORKDIR /src
