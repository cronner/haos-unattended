################################################################################
#
# haos-installer
#
################################################################################

HAOS_INSTALLER_VERSION = 0.1.0
HAOS_INSTALLER_SITE = $(BR2_EXTERNAL_HAOS_INSTALLER_PATH)/package/haos-installer
HAOS_INSTALLER_SITE_METHOD = local
HAOS_INSTALLER_LICENSE = MIT

# The Rust crate is built outside Buildroot by scripts/build-rust.sh (static
# x86_64-unknown-linux-musl). Buildroot only installs the finished binary into
# the initramfs; there is no Buildroot-side compilation of this package.
# Override HAOS_INSTALLER_BIN to use a binary from another location.
HAOS_INSTALLER_BIN ?= $(BR2_EXTERNAL_HAOS_INSTALLER_PATH)/../installer/target/x86_64-unknown-linux-musl/release/haos-installer

define HAOS_INSTALLER_INSTALL_TARGET_CMDS
	@test -x "$(HAOS_INSTALLER_BIN)" || { \
		echo "haos-installer: $(HAOS_INSTALLER_BIN) is missing"; \
		echo "haos-installer: run scripts/build-rust.sh first, or pass HAOS_INSTALLER_BIN=<path>"; \
		exit 1; \
	}
	$(INSTALL) -D -m 0755 "$(HAOS_INSTALLER_BIN)" $(TARGET_DIR)/usr/bin/haos-installer
endef

$(eval $(generic-package))
