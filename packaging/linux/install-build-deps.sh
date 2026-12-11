#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Installs what building, testing and packaging vbash needs on Ubuntu 24.04 (the CI runner): GStreamer with the
# plugins vbash bundles, gst-launch-1.0 (the reader tests' fixtures), GPUI's X11 and font libraries, ALSA, Mesa's
# software Vulkan for the GPU tests, Xvfb, and patchelf and zip for the AppImage.
set -euo pipefail
sudo apt-get update
sudo apt-get install -y --no-install-recommends pkg-config patchelf zip xvfb mesa-vulkan-drivers \
    libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev gstreamer1.0-plugins-base gstreamer1.0-plugins-good \
    gstreamer1.0-plugins-bad gstreamer1.0-plugins-ugly gstreamer1.0-libav gstreamer1.0-tools \
    libxkbcommon-dev libxkbcommon-x11-dev libx11-xcb-dev libxcb1-dev libwayland-dev libfontconfig-dev \
    libfreetype-dev libasound2-dev libzstd-dev
