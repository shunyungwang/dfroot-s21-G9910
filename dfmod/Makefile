# DirtyFrag module build.
# Modules: df_self   (self-contained second stage, device-agnostic scan)
#          df_stager (only when the profile has a measured selinux_state)
# Profile: scripts/firmware.conf — default G9910ZHSGHZB1 (SM-G9910),
#          G991BXXSJHZC2 (SM-G991B) selectable with S21_FIRMWARE=...
# Usage: make [KDIR=/path/to/kernel] [S21_FIRMWARE=G991BXXSJHZC2]
# Toolchain: clang-11 must be in PATH.
S21_ROOT    ?= $(abspath $(CURDIR)/..)
S21_GET     ?= sh $(S21_ROOT)/scripts/firmware-var.sh
S21_KCFLAGS := $(shell $(S21_GET) S21_KCFLAGS)
S21_SSTATE  := $(shell $(S21_GET) S21_SELINUX_STATE_ADDR)
KDIR        ?= $(shell $(S21_GET) S21_KERNEL_TREE)

obj-m += df_self.o
ifneq ($(S21_SSTATE),)
obj-m += df_stager.o
endif

all:
	@echo "-- firmware: $(shell $(S21_GET) S21_EXPECTED_VERMAGIC)"
	@echo "-- df_stager: $(if $(S21_SSTATE),selinux_state $(S21_SSTATE),skipped, address not measured)"
	$(MAKE) -C $(KDIR) M=$(CURDIR) ARCH=arm64 LLVM=1 \
		KCFLAGS="$(S21_KCFLAGS)" modules

clean:
	$(MAKE) -C $(KDIR) M=$(CURDIR) ARCH=arm64 LLVM=1 clean

.PHONY: all clean
