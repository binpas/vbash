# SPDX-License-Identifier: GPL-3.0-only
.DEFAULT_GOAL := all

CARGO ?= cargo
TARGET_DIR := $(abspath build/cargo)

.PHONY: all test clean
# Rename over the old binary: copying onto a running vbash fails with "Text file busy".
# build/vbash stays runnable in place; the tarball holds it and the examples under vbash-linux-x64/.
all:
	$(CARGO) build --locked --release -p vbash --target-dir "$(TARGET_DIR)"
	cp "$(TARGET_DIR)/release/vbash" build/vbash.tmp
	mv -f build/vbash.tmp build/vbash
	tar -czf build/vbash-linux-x64.tar.gz.tmp --transform 's,^,vbash-linux-x64/,' -C build vbash -C "$(CURDIR)" examples
	mv -f build/vbash-linux-x64.tar.gz.tmp build/vbash-linux-x64.tar.gz

test:
	$(CARGO) test --locked --release --workspace --target-dir "$(TARGET_DIR)"

clean:
	rm -rf build/cargo build/vbash build/vbash-linux-x64.tar.gz
