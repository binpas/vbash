# SPDX-License-Identifier: GPL-3.0-only
.DEFAULT_GOAL := all

CARGO ?= cargo
TARGET_DIR := $(abspath build/cargo)

.PHONY: all test clean
# Rename over the old binary: copying onto a running vbash fails with "Text file busy".
all:
	$(CARGO) build --locked --release -p vbash --target-dir "$(TARGET_DIR)"
	cp "$(TARGET_DIR)/release/vbash" build/vbash.tmp
	mv -f build/vbash.tmp build/vbash

test:
	$(CARGO) test --locked --release --workspace --target-dir "$(TARGET_DIR)"

clean:
	rm -rf build/cargo build/vbash
