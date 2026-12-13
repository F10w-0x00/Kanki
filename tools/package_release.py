#!/usr/bin/env python3
"""
tools/package_release.py
Builds and self-verifies a ready-to-extract Kanki release archive for Kindle Paperwhite 3:
  build/kanki-armel-v<version>.zip
Containing BOTH:
  - extensions/kanki/{config.xml,menu.json,kanki.sh,kanki-armel,views/,LICENSE,NOTICE,THIRD_PARTY_LICENSES.md}
  - documents/Kanki.sh (non-self-modifying KMC scriptlet, strict Unix LF)
"""
import argparse
import hashlib
import json
import os
import re
import stat
import sys
import xml.etree.ElementTree as ET
import zipfile

EXCLUDED_VIEW_DIRS = {"user_fonts", "user", "anthropic", "__pycache__"}
EXCLUDED_FILENAMES = {".DS_Store", "Thumbs.db"}
BINARY_EXTS = (".ttf", ".otf", ".woff", ".woff2", ".png", ".jpg", ".jpeg", ".gif", ".ico", ".zip")
FIXED_ZIP_TIME = (2025, 1, 1, 0, 0, 0)


def read_crate_version(repo_root):
    cargo_toml = os.path.join(repo_root, "Cargo.toml")
    text = open(cargo_toml, "r", encoding="utf-8").read()
    m = re.search(r'^version\s*=\s*"([^"]+)"', text, re.M)
    if not m:
        raise RuntimeError(f"Could not parse crate version from {cargo_toml}")
    return m.group(1)


def read_lf_bytes(path, label):
    data = open(path, "rb").read()
    if b"\r\n" in data:
        raise RuntimeError(f"CRLF detected in {label} ({path}); strict Unix LF required!")
    return data


def validate_inputs(repo_root, binary_path):
    if not os.path.isfile(binary_path):
        raise RuntimeError(f"ARMEL binary not found: {binary_path}")
    with open(binary_path, "rb") as f:
        magic = f.read(4)
    if magic != b"\x7fELF":
        raise RuntimeError(f"Binary {binary_path} is not a valid ELF file (magic={magic!r})")

    kual_xml = os.path.join(repo_root, "packaging", "kual", "config.xml")
    kual_json = os.path.join(repo_root, "packaging", "kual", "menu.json")
    kual_sh = os.path.join(repo_root, "packaging", "kual", "kanki.sh")
    kmc_sh = os.path.join(repo_root, "packaging", "kmc", "Kanki.sh")

    for req in (
        kual_xml,
        kual_json,
        kual_sh,
        kmc_sh,
        os.path.join(repo_root, "LICENSE"),
        os.path.join(repo_root, "NOTICE"),
        os.path.join(repo_root, "THIRD_PARTY_LICENSES.md"),
        os.path.join(repo_root, "views", "card.html"),
    ):
        if not os.path.isfile(req):
            raise RuntimeError(f"Required release file missing: {req}")

    # Validate KUAL XML
    xml_bytes = read_lf_bytes(kual_xml, "packaging/kual/config.xml")
    root = ET.fromstring(xml_bytes.decode("utf-8"))
    ext_id = root.findtext("./information/id")
    if ext_id != "kanki":
        raise RuntimeError(f"Unexpected KUAL extension id in config.xml: {ext_id!r}")

    # Validate KUAL menu JSON
    json_bytes = read_lf_bytes(kual_json, "packaging/kual/menu.json")
    menu_doc = json.loads(json_bytes.decode("utf-8"))
    if not isinstance(menu_doc.get("items"), list) or not menu_doc["items"]:
        raise RuntimeError("packaging/kual/menu.json must define a non-empty 'items' array")
    actions = [
        sub.get("action")
        for top in menu_doc["items"]
        for sub in top.get("items", [])
    ]
    if "./kanki.sh" not in actions:
        raise RuntimeError(f"packaging/kual/menu.json missing './kanki.sh' action: {actions}")

    # Validate launchers (strict LF, zero self-modifying sed -i)
    kual_sh_text = read_lf_bytes(kual_sh, "packaging/kual/kanki.sh").decode("utf-8")
    kmc_sh_text = read_lf_bytes(kmc_sh, "packaging/kmc/Kanki.sh").decode("utf-8")
    if "sed -i" in kmc_sh_text or "sed -i" in kual_sh_text:
        raise RuntimeError("Launcher scripts must NEVER self-modify on FAT32 via 'sed -i'!")
    if "XDG_CACHE_HOME=/tmp/kanki_xdg/cache" not in kual_sh_text:
        raise RuntimeError("packaging/kual/kanki.sh missing XDG_CACHE_HOME=/tmp/kanki_xdg/cache")
    if "KANKI_LOG_DIR=" not in kual_sh_text:
        raise RuntimeError("packaging/kual/kanki.sh missing KANKI_LOG_DIR export")


def add_zip_file(zf, arcname, data, mode=0o644):
    zi = zipfile.ZipInfo(filename=arcname, date_time=FIXED_ZIP_TIME)
    zi.compress_type = zipfile.ZIP_DEFLATED
    zi.create_system = 3  # Unix
    zi.external_attr = (stat.S_IFREG | mode) << 16
    zf.writestr(zi, data)


def build_release_zip(repo_root, binary_path, output_path):
    validate_inputs(repo_root, binary_path)
    os.makedirs(os.path.dirname(os.path.abspath(output_path)), exist_ok=True)

    entries = []
    # 1. KUAL extension root files
    entries.append(("extensions/kanki/config.xml", os.path.join(repo_root, "packaging", "kual", "config.xml"), 0o644, False))
    entries.append(("extensions/kanki/menu.json", os.path.join(repo_root, "packaging", "kual", "menu.json"), 0o644, False))
    entries.append(("extensions/kanki/kanki.sh", os.path.join(repo_root, "packaging", "kual", "kanki.sh"), 0o755, False))
    entries.append(("extensions/kanki/kanki-armel", binary_path, 0o755, True))
    entries.append(("extensions/kanki/LICENSE", os.path.join(repo_root, "LICENSE"), 0o644, False))
    entries.append(("extensions/kanki/NOTICE", os.path.join(repo_root, "NOTICE"), 0o644, False))
    entries.append(("extensions/kanki/THIRD_PARTY_LICENSES.md", os.path.join(repo_root, "THIRD_PARTY_LICENSES.md"), 0o644, False))

    # 2. KMC scriptlet
    entries.append(("documents/Kanki.sh", os.path.join(repo_root, "packaging", "kmc", "Kanki.sh"), 0o755, False))

    # 3. Clean views/ tree (excluding any private/user_fonts/anthropic directories)
    views_root = os.path.join(repo_root, "views")
    for root, dirs, files in os.walk(views_root):
        dirs[:] = sorted(d for d in dirs if d not in EXCLUDED_VIEW_DIRS)
        for fname in sorted(files):
            if fname in EXCLUDED_FILENAMES:
                continue
            full = os.path.join(root, fname)
            rel = os.path.relpath(full, views_root).replace("\\", "/")
            arc = f"extensions/kanki/views/{rel}"
            is_bin = fname.lower().endswith(BINARY_EXTS)
            entries.append((arc, full, 0o644, is_bin))

    entries.sort(key=lambda item: item[0])

    with zipfile.ZipFile(output_path, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=6) as zf:
        for arcname, src_path, mode, is_bin in entries:
            if is_bin:
                data = open(src_path, "rb").read()
            else:
                data = read_lf_bytes(src_path, arcname)
            add_zip_file(zf, arcname, data, mode=mode)

    verify_release_zip(output_path)

    zip_bytes = open(output_path, "rb").read()
    digest = hashlib.sha256(zip_bytes).hexdigest()
    print(f"[PASS] Packaged & verified {output_path} ({len(entries)} files, {len(zip_bytes)} bytes)")
    print(f"       SHA-256: {digest}")
    return digest


def verify_release_zip(zip_path):
    required = {
        "extensions/kanki/config.xml",
        "extensions/kanki/menu.json",
        "extensions/kanki/kanki.sh",
        "extensions/kanki/kanki-armel",
        "extensions/kanki/LICENSE",
        "extensions/kanki/NOTICE",
        "extensions/kanki/THIRD_PARTY_LICENSES.md",
        "extensions/kanki/views/card.html",
        "extensions/kanki/views/card.css",
        "extensions/kanki/views/card.js",
        "documents/Kanki.sh",
    }
    exec_required = {
        "extensions/kanki/kanki-armel",
        "extensions/kanki/kanki.sh",
        "documents/Kanki.sh",
    }

    with zipfile.ZipFile(zip_path, "r") as zf:
        bad = zf.testzip()
        if bad is not None:
            raise RuntimeError(f"Corrupt zip entry detected: {bad}")
        names = set(zf.namelist())
        missing = sorted(required - names)
        if missing:
            raise RuntimeError(f"Release zip missing required files: {missing}")

        for name in names:
            if "anthropic" in name.lower() or "user_fonts" in name.lower():
                raise RuntimeError(f"Forbidden private/user font entry in release zip: {name}")

        for exec_name in exec_required:
            info = zf.getinfo(exec_name)
            mode = (info.external_attr >> 16) & 0o777
            if (mode & 0o111) != 0o111:
                raise RuntimeError(f"Expected executable bits (0755) on {exec_name}, got 0o{mode:o}")

        # Re-validate XML, JSON, and LF on text files extracted from the archive
        ET.fromstring(zf.read("extensions/kanki/config.xml").decode("utf-8"))
        json.loads(zf.read("extensions/kanki/menu.json").decode("utf-8"))
        for info in zf.infolist():
            if info.filename == "extensions/kanki/kanki-armel" or info.filename.lower().endswith(BINARY_EXTS):
                continue
            raw = zf.read(info.filename)
            if b"\x00" not in raw and b"\r\n" in raw:
                raise RuntimeError(f"CRLF detected inside release zip entry: {info.filename}")


def main():
    repo_default = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    parser = argparse.ArgumentParser(description="Package Kanki KUAL + KMC release archive.")
    parser.add_argument("--repo-root", default=repo_default)
    parser.add_argument("--binary", default=None, help="Path to stripped kanki-armel ELF binary")
    parser.add_argument("--output", default=None, help="Output zip path")
    args = parser.parse_args()

    repo_root = os.path.abspath(args.repo_root)
    version = read_crate_version(repo_root)
    binary_path = os.path.abspath(args.binary or os.path.join(repo_root, "build", "kanki-armel"))
    output_path = os.path.abspath(
        args.output or os.path.join(repo_root, "build", f"kanki-armel-v{version}.zip")
    )

    build_release_zip(repo_root, binary_path, output_path)


if __name__ == "__main__":
    main()
