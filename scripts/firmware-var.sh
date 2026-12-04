#!/bin/sh
# Print one value from scripts/firmware.conf (used by kbuild Makefiles).
#   sh scripts/firmware-var.sh [S21_KCFLAGS|S21_KERNEL_TREE|S21_LOCALVERSION|
#                               S21_EXPECTED_VERMAGIC|S21_SELINUX_STATE_ADDR]
set -eu

S21_ROOT=${S21_ROOT:-$(cd -- "$(dirname -- "$0")/.." && pwd)}
. "$S21_ROOT/scripts/firmware.conf"

case "${1:-S21_KCFLAGS}" in
S21_KCFLAGS)           printf '%s\n' "$S21_KCFLAGS" ;;
S21_KERNEL_TREE)       printf '%s\n' "$S21_KERNEL_TREE" ;;
S21_LOCALVERSION)      printf '%s\n' "$S21_LOCALVERSION" ;;
S21_EXPECTED_VERMAGIC) printf '%s\n' "$S21_EXPECTED_VERMAGIC" ;;
S21_SELINUX_STATE_ADDR) printf '%s\n' "$S21_SELINUX_STATE_ADDR" ;;
S21_SELINUX_ENFORCING_ADDR) printf '%s\n' "$S21_SELINUX_ENFORCING_ADDR" ;;
S21_KLN_FILE_ADDR)     printf '%s\n' "$S21_KLN_FILE_ADDR" ;;
S21_KLN_TEXT_BASE)     printf '%s\n' "$S21_KLN_TEXT_BASE" ;;
*)
	echo "firmware-var.sh: unknown key '$1'" >&2
	exit 2
	;;
esac
