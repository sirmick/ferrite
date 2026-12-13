#!/usr/bin/env bash
# Build the SoapySDR module (driver=rspdx) and install it next to the other
# modules. Uses ferrite's local SoapySDR prefix (scripts/build-soapysdr.sh)
# unless SOAPYSDR_PREFIX is set.
#
# The open driver claims the RSPdx directly over usbfs, so the SDRplay
# service must not hold it:  sudo systemctl stop sdrplay
# (and `disable` it to make the switch stick across reboots).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
prefix=${SOAPYSDR_PREFIX:-$root/soapysdr}
[ -e "$prefix/include/SoapySDR/Device.hpp" ] || { echo "no SoapySDR at $prefix (set SOAPYSDR_PREFIX)" >&2; exit 1; }
moddir=$(ls -d "$prefix"/lib/SoapySDR/modules* | head -1)
(cd "$root" && SOAPYSDR_PREFIX="$prefix" cargo build --release -p rspdx-soapy)
install -m 0755 "$root/target/release/librspdxSupport.so" "$moddir/"
echo "installed $moddir/librspdxSupport.so — check: SoapySDRUtil --find=driver=rspdx"
