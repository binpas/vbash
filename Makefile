# SPDX-License-Identifier: GPL-3.0-only
.DEFAULT_GOAL := all

CARGO ?= cargo
TARGET_DIR := $(abspath build/cargo)

.PHONY: all check-release test test-media test-reader smoke clean
# Rename over the old binary: copying onto a running vbash fails with "Text file busy".
# build/vbash stays runnable in place; the tarball holds it and the examples under vbash-linux-x64/.
all:
	$(CARGO) build --locked --release -p vbash --target-dir "$(TARGET_DIR)"
	cp "$(TARGET_DIR)/release/vbash" build/vbash.tmp
	mv -f build/vbash.tmp build/vbash
	tar -czf build/vbash-linux-x64.tar.gz.tmp --transform 's,^,vbash-linux-x64/,' -C build vbash -C "$(CURDIR)" examples LICENSE
	mv -f build/vbash-linux-x64.tar.gz.tmp build/vbash-linux-x64.tar.gz

check-release:
	python3 packaging/check_versions.py
	python3 -B -m unittest discover -s packaging -p 'test_*.py'

test:
	$(CARGO) test --locked --release --workspace --target-dir "$(TARGET_DIR)"

test-media:
	bash scripts/test-media.sh "$(CARGO)" "$(TARGET_DIR)" $(if $(TEST),"$(TEST)")

# The reader tests need only gst-launch-1.0 and the GStreamer plugins: no sound server.
test-reader:
	bash scripts/test-media.sh --reader "$(CARGO)" "$(TARGET_DIR)" $(if $(TEST),"$(TEST)")

smoke: all
	bash scripts/smoke-linux.sh

clean:
	rm -rf build/cargo build/vbash build/vbash-linux-x64.tar.gz build/AppDir build/*.AppImage build/vbash.app build/vbash.iconset build/dmg build/*.dmg build/vbash-windows-x64* build/smoke.png build/vm-smoke.png
