#!/bin/sh
# Builds build/firmware.elf. Needs the ARM GNU toolchain; if it is not on the
# PATH, set STACKCHECK_GCC_PREFIX, such as C:/arm/bin/arm-none-eabi-
set -e
cd "$(dirname "$0")"
mkdir -p build
for file in board/*.c src/*.c; do
    "${STACKCHECK_GCC_PREFIX:-arm-none-eabi-}gcc" -mcpu=cortex-m4 -mthumb -O2 -g -ffreestanding \
        -ffunction-sections -fdata-sections -Wall -Iboard -Isrc -fstack-usage \
        -c "$file" -o "build/$(basename "$file" .c).o"
done
"${STACKCHECK_GCC_PREFIX:-arm-none-eabi-}gcc" -mcpu=cortex-m4 -mthumb -nostdlib -Wl,--gc-sections \
    -T board/link.ld build/*.o -o build/firmware.elf
