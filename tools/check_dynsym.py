#!/usr/bin/env python3
import sys
import subprocess


def check_dynsym(binary_path):
    print("=== Checking .dynsym Symbol Isolation for {} ===".format(binary_path))

    # Forbidden symbols that MUST NOT be exported into .dynsym by the Kanki binary:
    # 1. sqlite3_* (bundled statically via rusqlite/libsqlite3-sys and renamed to anki_sqlite3_*
    #    by tools/arm_linker_wrapper.sh to prevent heap/symbol collision with Kindle OS
    #    libwebkitgtk-1.0 / libsoup-2.4 / system libsqlite3.so.0)
    # 2. archive_* and json_* (must never leak from any static archive into Kindle OS runtime)
    FORBIDDEN_EXPORT_PREFIXES = ("sqlite3_", "archive_", "json_")
    # Bundled SQLite references must also NEVER appear as undefined dynamic imports
    # (otherwise the binary could bind to Kindle's system libsqlite3.so.0 at runtime).
    FORBIDDEN_IMPORT_PREFIXES = ("sqlite3_",)

    leaked_exports = []
    leaked_imports = []

    try:
        from elftools.elf.elffile import ELFFile
        with open(binary_path, "rb") as f:
            elf = ELFFile(f)
            dynsym = elf.get_section_by_name(".dynsym")
            if not dynsym:
                print("[WARNING] No .dynsym section found in binary.")
                return True

            for sym in dynsym.iter_symbols():
                bind = sym["st_info"]["bind"]
                shndx = sym["st_shndx"]
                name = sym.name
                if shndx != "SHN_UNDEF" and bind in ("STB_GLOBAL", "STB_WEAK"):
                    if name.startswith(FORBIDDEN_EXPORT_PREFIXES):
                        leaked_exports.append((name, bind, shndx))
                elif shndx == "SHN_UNDEF":
                    if name.startswith(FORBIDDEN_IMPORT_PREFIXES):
                        leaked_imports.append((name, bind, shndx))

    except ImportError:
        p = subprocess.Popen(
            ["readelf", "--dyn-syms", "-W", binary_path],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            universal_newlines=True,
        )
        out, err = p.communicate()
        if p.returncode != 0:
            print("[ERROR] Failed to run readelf: {}".format(err))
            return False

        for line in out.splitlines():
            parts = line.strip().split()
            # Standard readelf --dyn-syms format:
            # Num: Value Size Type Bind Vis Ndx Name
            if len(parts) >= 8 and parts[0].endswith(":"):
                bind = parts[4]
                ndx = parts[6]
                name = parts[7]
                if ndx != "UND" and bind in ("GLOBAL", "WEAK"):
                    if name.startswith(FORBIDDEN_EXPORT_PREFIXES):
                        leaked_exports.append((name, bind, ndx))
                elif ndx == "UND":
                    if name.startswith(FORBIDDEN_IMPORT_PREFIXES):
                        leaked_imports.append((name, bind, ndx))

    ok = True
    if leaked_exports:
        ok = False
        print(
            "[FAIL] STATIC SYMBOL EXPORT LEAKAGE DETECTED in .dynsym! Total: {}".format(
                len(leaked_exports)
            )
        )
        for name, bind, ndx in leaked_exports[:20]:
            print("    {} (bind: {}, ndx: {})".format(name, bind, ndx))
        if len(leaked_exports) > 20:
            print("    ... and {} more symbols.".format(len(leaked_exports) - 20))
        print(
            "\n[REMEDY] Ensure tools/arm_linker_wrapper.sh runs objcopy --redefine-syms and passes -Wl,--exclude-libs,ALL"
        )

    if leaked_imports:
        ok = False
        print(
            "[FAIL] UNDEFINED sqlite3_* DYNAMIC IMPORTS DETECTED in .dynsym! Total: {}".format(
                len(leaked_imports)
            )
        )
        for name, bind, ndx in leaked_imports[:20]:
            print("    {} (bind: {}, ndx: {})".format(name, bind, ndx))
        if len(leaked_imports) > 20:
            print("    ... and {} more symbols.".format(len(leaked_imports) - 20))
        print(
            "\n[REMEDY] Ensure every object/archive referencing sqlite3_* is renamed consistently to anki_sqlite3_*"
        )

    if ok:
        print(
            "[PASS] 0 forbidden static library symbols exported and 0 undefined sqlite3_* imports in .dynsym. Symbol isolation verified!"
        )
    return ok


if __name__ == "__main__":
    if len(sys.argv) < 2:
        print("Usage: check_dynsym.py <binary>")
        sys.exit(1)
    ok = check_dynsym(sys.argv[1])
    sys.exit(0 if ok else 1)
