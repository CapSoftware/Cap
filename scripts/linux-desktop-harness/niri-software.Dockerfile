# vkms uses software EGL. Its fences can lack an exportable fd, so niri must
# finish rendering before handing a DMA-BUF to PipeWire. Without this wait,
# readers can see partly black frames even after DMA_BUF_IOCTL_SYNC succeeds.
FROM cap-harness-arch AS build
RUN pacman -Sy --noconfirm --needed base-devel git rust clang libinput libxkbcommon mesa \
      pipewire seatd pango libdisplay-info libglvnd systemd-libs >/dev/null
RUN git clone --depth 1 --branch v26.04 https://github.com/YaLTeR/niri /niri
WORKDIR /niri
# Arch's niri 26.04 backports niri-wm/niri#4916 for libdisplay-info 0.4.
RUN git fetch --depth 2 origin 0cc53dd792dc308101308f9a6f37c3e2e3b3b953 \
    && git diff -U1 FETCH_HEAD^ FETCH_HEAD -- Cargo.toml Cargo.lock | git apply
RUN grep -n 'software EGL renderers are skipped' src/backend/tty.rs \
    && sed -i 's/!egl_device.is_software(),/true,/' src/backend/tty.rs \
    && grep -n 'software EGL renderers are skipped' -B2 src/backend/tty.rs
COPY niri-vkms-sync.patch /tmp/niri-vkms-sync.patch
RUN git apply /tmp/niri-vkms-sync.patch && cargo build --release --locked
FROM cap-harness-arch
COPY --from=build /niri/target/release/niri /usr/bin/niri
