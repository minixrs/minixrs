# external/limine/Makefile
#
# Downloads the Limine bootloader at a pinned release and extracts what
# minix.rs needs:
#   - BOOTAA64.EFI   aarch64 UEFI bootloader binary
#   - limine.h       protocol header (reference; Rust bindings live in kernel/)
#
# Since Limine 12.0.0 binaries ship as a release asset, `limine-binary.tar.gz`
# (the `vN.x-binary` branches end at v11), and the header ships only in the
# separate limine-protocol repository. A release asset can be replaced
# upstream where a commit cannot, so each download is checked against a
# SHA-256 recorded here BEFORE anything is extracted or kept: the hash is the
# pin. To move the pin, change the version, download the asset, hash it and
# the BOOTAA64.EFI inside it, read the ChangeLog between the two versions,
# and boot.
#
# LIMINE_PROTOCOL_COMMIT is the limine-protocol commit that release's own
# `bootstrap` script builds against -- the header the loader was compiled
# with, not the newest one.
#
# The kernel asks for one base revision and refuses a loader that does not
# grant it (kernel/src/arch/aarch64/limine.rs), so a pin move that changes
# what Limine supports is a kernel change too.
#
# tools/qemu-run.sh runs `make` here before every image build. The downloads
# are skipped when the pinned files are present, but the two EXTRACTED files
# are checked against their own hashes every time and replaced if they
# differ: file timestamps cannot tell a loader left behind by another pin
# (a branch switched back, a bisect, a file put there by hand) from the right
# one, and two loaders that both grant the kernel's base revision would boot
# either without complaint. Outputs land in $(DIST)/ and are gitignored.

LIMINE_VERSION = 12.12.0
LIMINE_SHA256  = c79f417dbda8f431c6907f1306da83205fe4200130d7d5011786d290e860ff40
LIMINE_URL     = https://github.com/Limine-Bootloader/Limine/releases/download/v$(LIMINE_VERSION)/limine-binary.tar.gz
# Of BOOTAA64.EFI as that tarball holds it.
LIMINE_EFI_SHA256 = 1b91a27b66deadf48f31b43596b8a925afdab69a6476fee3ed1797421275b3f5

LIMINE_PROTOCOL_COMMIT = 877c2d4c50e170575f8b8e7fbf7b8fa89b1dc157
LIMINE_H_SHA256        = bd2fa78d45353725952d7f9bd1fec17e3e19e4721af95f961d4d6b9285a1ffeb
LIMINE_H_URL           = https://raw.githubusercontent.com/Limine-Bootloader/limine-protocol/$(LIMINE_PROTOCOL_COMMIT)/include/limine.h

DIST = dist

# Named for what they pin, so moving a pin makes the old download stale by
# name.
LIMINE_TARBALL = $(DIST)/limine-binary-$(LIMINE_VERSION).tar.gz
LIMINE_H_PIN   = $(DIST)/limine-$(LIMINE_PROTOCOL_COMMIT).h

# macOS ships `shasum`; a Linux box has `sha256sum` and usually, not always,
# `shasum` too (tools/build-musl.sh makes the same choice). Both read
# "<hash>  <file>" lines with `-c -`.
SHA256SUM := $(shell command -v sha256sum >/dev/null 2>&1 && echo sha256sum || echo shasum -a 256)

.PHONY: all clean distclean

# A recipe, not a file dependency, so it runs every time (see above).
all: $(LIMINE_TARBALL) $(LIMINE_H_PIN)
	@echo "$(LIMINE_EFI_SHA256)  $(DIST)/BOOTAA64.EFI" | $(SHA256SUM) -c - >/dev/null 2>&1 || { \
		echo "==> Extracting Limine $(LIMINE_VERSION)..."; \
		tar xzf $(LIMINE_TARBALL) --strip-components=1 -C $(DIST) limine-binary/BOOTAA64.EFI && \
		echo "$(LIMINE_EFI_SHA256)  $(DIST)/BOOTAA64.EFI" | $(SHA256SUM) -c -; }
	@echo "$(LIMINE_H_SHA256)  $(DIST)/limine.h" | $(SHA256SUM) -c - >/dev/null 2>&1 || { \
		cp $(LIMINE_H_PIN) $(DIST)/limine.h && \
		echo "$(LIMINE_H_SHA256)  $(DIST)/limine.h" | $(SHA256SUM) -c -; }

# Download to a temporary name, verify, then rename: a file under the pinned
# name has always passed its check.
$(LIMINE_TARBALL):
	@mkdir -p $(DIST)
	@echo "==> Downloading Limine $(LIMINE_VERSION)..."
	curl -fL -o $@.tmp $(LIMINE_URL)
	echo "$(LIMINE_SHA256)  $@.tmp" | $(SHA256SUM) -c -
	mv $@.tmp $@

$(LIMINE_H_PIN):
	@mkdir -p $(DIST)
	@echo "==> Downloading limine.h @ $(LIMINE_PROTOCOL_COMMIT)..."
	curl -fL -o $@.tmp $(LIMINE_H_URL)
	echo "$(LIMINE_H_SHA256)  $@.tmp" | $(SHA256SUM) -c -
	mv $@.tmp $@

clean:
	rm -f $(DIST)/BOOTAA64.EFI $(DIST)/limine.h

distclean:
	rm -rf $(DIST)
