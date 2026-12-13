#!/usr/bin/env python3
"""
tools/check_elf_abi.py
Mechanical ELF ABI gate for Kindle Paperwhite 3 (KPW3 / ARMv7-A armel soft-float):
- ELF32, little-endian (ELFDATA2LSB), EM_ARM
- EABI5 (EF_ARM_EABIMASK == 0x05000000)
- Soft-float ABI (EF_ARM_ABI_FLOAT_SOFT 0x0200 set; EF_ARM_ABI_FLOAT_HARD 0x0400 clear)
- Dynamic interpreter PT_INTERP == /lib/ld-linux.so.3 (never /lib/ld-linux-armhf.so.3)
"""
import struct
import subprocess
import sys

ELF_MAGIC = b"\x7fELF"
ELFCLASS32 = 1
ELFDATA2LSB = 1
EM_ARM = 40
PT_INTERP = 3

EF_ARM_EABIMASK = 0xFF000000
EF_ARM_EABI_VER5 = 0x05000000
EF_ARM_ABI_FLOAT_SOFT = 0x00000200
EF_ARM_ABI_FLOAT_HARD = 0x00000400
EXPECTED_INTERP = "/lib/ld-linux.so.3"


def check_elf_abi(binary_path):
    print("=== Checking ARMEL Soft-Float ELF ABI for {} ===".format(binary_path))
    with open(binary_path, "rb") as f:
        data = f.read()

    if len(data) < 52 or data[:4] != ELF_MAGIC:
        print("[FAIL] Not a valid ELF binary.")
        return False

    ei_class, ei_data = data[4], data[5]
    if ei_class != ELFCLASS32 or ei_data != ELFDATA2LSB:
        print("[FAIL] Expected ELF32 LSB (got class={}, data={}).".format(ei_class, ei_data))
        return False

    e_type, e_machine, e_version, e_entry, e_phoff, e_shoff, e_flags, e_ehsize, e_phentsize, e_phnum = (
        struct.unpack_from("<HHIIIIIHHH", data, 16)
    )
    if e_machine != EM_ARM:
        print("[FAIL] Expected EM_ARM (40), got e_machine={}.".format(e_machine))
        return False

    eabi_ver = e_flags & EF_ARM_EABIMASK
    soft_float = bool(e_flags & EF_ARM_ABI_FLOAT_SOFT)
    hard_float = bool(e_flags & EF_ARM_ABI_FLOAT_HARD)

    interp = None
    for i in range(e_phnum):
        off = e_phoff + i * e_phentsize
        if off + 32 > len(data):
            break
        p_type, p_offset, _vaddr, _paddr, p_filesz, _memsz, _flags, _align = struct.unpack_from(
            "<IIIIIIII", data, off
        )
        if p_type == PT_INTERP:
            raw = data[p_offset : p_offset + p_filesz]
            interp = raw.split(b"\x00", 1)[0].decode("ascii", errors="replace")
            break

    print("  ELF Class / Endian: ELF32 LSB (EM_ARM)")
    print("  e_flags:            0x{:08x} (EABI5={}, soft-float={}, hard-float={})".format(
        e_flags, eabi_ver == EF_ARM_EABI_VER5, soft_float, hard_float
    ))
    print("  PT_INTERP:          {}".format(interp))

    # Print key .ARM.attributes tags when readelf is available
    try:
        p = subprocess.Popen(
            ["readelf", "-A", binary_path],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            universal_newlines=True,
        )
        out, _ = p.communicate()
        if p.returncode == 0:
            for line in out.splitlines():
                stripped = line.strip()
                if any(
                    stripped.startswith(k)
                    for k in (
                        "Tag_CPU_name:",
                        "Tag_CPU_arch:",
                        "Tag_THUMB_ISA_use:",
                        "Tag_FP_arch:",
                        "Tag_Advanced_SIMD_arch:",
                        "Tag_ABI_VFP_args:",
                    )
                ):
                    print("  {}".format(stripped))
    except OSError:
        pass

    ok = True
    if eabi_ver != EF_ARM_EABI_VER5:
        print("[FAIL] Expected ARM EABI5 (0x05000000), got 0x{:08x}.".format(eabi_ver))
        ok = False
    if not soft_float or hard_float:
        print("[FAIL] Binary MUST use soft-float ABI (EF_ARM_ABI_FLOAT_SOFT=1, EF_ARM_ABI_FLOAT_HARD=0)!")
        ok = False
    if interp != EXPECTED_INTERP:
        print("[FAIL] Expected PT_INTERP '{}', got '{}'.".format(EXPECTED_INTERP, interp))
        ok = False

    if ok:
        print("[PASS] Verified ARM EABI5 soft-float ABI (0x{:08x}) & interpreter {}!".format(
            e_flags, interp
        ))
    return ok


if __name__ == "__main__":
    if len(sys.argv) < 2:
        print("Usage: check_elf_abi.py <binary>")
        sys.exit(1)
    sys.exit(0 if check_elf_abi(sys.argv[1]) else 1)
