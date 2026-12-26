#!/bin/sh
# Our CI runs this. It must end with PASS before a release.
set -e
cd "$(dirname "$0")"
./build.sh
stackcheck check build/firmware.elf --mcu STM32F407VG --accept accepted.txt
