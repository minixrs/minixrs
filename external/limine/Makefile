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
# pin. To move the pin, change the version, download the asset, hash it, read
# the ChangeLog between the two versions, and boot.
#
# LIMINE_PROTOCOL_COMMIT is the limine-protocol commit that release's own
# `bootstrap` script builds against -- the header the loader was compiled
# with, not the newest one.
#
# The kernel asks for one base revision and refuses a loader that does not
# grant it (kernel/src/arch/aarch64/limine.rs), so a pin move that changes
# what Limine supports is a kernel change too.
#
# tools/qemu-run.sh runs `make` here before every boot; it is a no-op when
# the pinned files are present. Outputs land in $(DIST)/ and are gitignored.

LIMINE_VERSION = 12.12.0
LIMINE_SHA256  = c79f417dbda8f431c6907f1306da83205fe4200130d7d5011786d290e860ff40
LIMINE_URL     = https://github.com/Limine-Bootloader/Limine/releases/download/v$(LIMINE_VERSION)/limine-binary.tar.gz

LIMINE_PROTOCOL_COMMIT = 877c2d4c50e170575f8b8e7fbf7b8fa89b1dc157
LIMINE_H_SHA256        = bd2fa78d45353725952d7f9bd1fec17e3e19e4721af95f961d4d6b9285a1ffeb
LIMINE_H_URL           = https://raw.githubusercontent.com/Limine-Bootloader/limine-protocol/$(LIMINE_PROTOCOL_COMMIT)/include/limine.h

DIST = dist

# Named for what they pin, so moving a pin makes the old download stale by
# name and the extracted files stale by timestamp.
LIMINE_TARBALL = $(DIST)/limine-binary-$(LIMINE_VERSION).tar.gz
LIMINE_H_PIN   = $(DIST)/limine-$(LIMINE_PROTOCOL_COMMIT).h

.PHONY: all clean distclean

all: $(DIST)/BOOTAA64.EFI $(DIST)/limine.h

# Download to a temporary name, verify, then rename: a file under the pinned
# name has always passed its check.
$(LIMINE_TARBALL):
	@mkdir -p $(DIST)
	@echo "==> Downloading Limine $(LIMINE_VERSION)..."
	curl -fL -o $@.tmp $(LIMINE_URL)
	echo "$(LIMINE_SHA256)  $@.tmp" | shasum -a 256 -c -
	mv $@.tmp $@

$(LIMINE_H_PIN):
	@mkdir -p $(DIST)
	@echo "==> Downloading limine.h @ $(LIMINE_PROTOCOL_COMMIT)..."
	curl -fL -o $@.tmp $(LIMINE_H_URL)
	echo "$(LIMINE_H_SHA256)  $@.tmp" | shasum -a 256 -c -
	mv $@.tmp $@

$(DIST)/BOOTAA64.EFI: $(LIMINE_TARBALL)
	@echo "==> Extracting Limine $(LIMINE_VERSION)..."
	tar xzf $(LIMINE_TARBALL) --strip-components=1 -C $(DIST) limine-binary/BOOTAA64.EFI
	@touch $@

$(DIST)/limine.h: $(LIMINE_H_PIN)
	cp $(LIMINE_H_PIN) $@

clean:
	rm -f $(DIST)/BOOTAA64.EFI $(DIST)/limine.h

distclean:
	rm -rf $(DIST)
