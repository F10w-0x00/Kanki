#!/usr/bin/env python3
"""
tools/deploy_to_kindle.py
Cross-platform, safety-first deployment tool for Kanki on Kindle Paperwhite 3.

Key safety guarantees:
- Supports Windows, macOS, and Linux Kindle mount auto-detection plus --target <dir>.
- Supports --prod (default: extensions/kanki + /mnt/us/anki_data) and
  --dev (extensions/kanki-dev + /mnt/us/anki_data_test), plus --dry-run.
- Deploys BOTH the complete KUAL extension (config.xml, menu.json, kanki.sh,
  kanki-armel, views/ excluding private user_fonts/, LICENSE, NOTICE,
  THIRD_PARTY_LICENSES.md) AND the non-self-modifying KMC scriptlet
  (documents/Kanki.sh or documents/Kanki_Dev.sh, strict LF, zero `sed -i`).
- Aligns generated config.ini 100% with src/config.rs while strictly preserving
  any existing config.ini and user_fonts/ on the device.
- Enforces mandatory pre-deploy backup verification whenever existing anki_data
  or anki_data_test collections are detected at --target (via --backup-verified
  or --create-backup with full SHA-256 verification), and verifies 0-byte
  modification of all collection directories before & after deploy.
"""

import argparse
import hashlib
import json
import os
import shutil
import sys
import xml.etree.ElementTree as ET

EXCLUDED_VIEW_DIRS = {"user_fonts", "user", "anthropic", "__pycache__"}
EXCLUDED_FILENAMES = {".DS_Store", "Thumbs.db"}
COLLECTION_DIR_NAMES = ("anki_data", "anki_data_test")
COLLECTION_CRITICAL_FILES = (
    "collection.anki2",
    "collection.anki2-wal",
    "collection.anki2-shm",
)
TEXT_EXTS = (".xml", ".json", ".sh", ".ini", ".html", ".css", ".js", ".md", ".txt")


def build_default_config_ini(collection_dir):
    """Exact 1:1 match with src/config.rs AppConfig::serialize_ini()."""
    return (
        "[General]\n"
        f"collection_dir={collection_dir}\n"
        "hkey=\n"
        "sync_server=\n"
        "sync_endpoint_cache=\n"
        "font_size_px=42\n"
        "language=en\n"
        "font_sans_path=\n"
        "font_mono_path=\n"
        "font_cjk_path=\n"
        "refresh_interval_cards=20\n"
        "focus_timer_secs=20\n"
    )


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        while True:
            chunk = f.read(1024 * 1024)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def snapshot_directory_hashes(dir_path):
    """Return sorted {rel_posix_path: (size, sha256)} for all files under dir_path."""
    if not os.path.isdir(dir_path):
        return {}
    result = {}
    for root, dirs, files in os.walk(dir_path):
        dirs.sort()
        for name in sorted(files):
            full = os.path.join(root, name)
            rel = os.path.relpath(full, dir_path).replace("\\", "/")
            st = os.stat(full)
            result[rel] = (st.st_size, sha256_file(full))
    return result


def is_subpath(child, parent):
    try:
        child_real = os.path.realpath(child)
        parent_real = os.path.realpath(parent)
        return os.path.commonpath([child_real, parent_real]) == parent_real
    except ValueError:
        return False


def looks_like_kindle_root(path):
    if not os.path.isdir(path):
        return False
    markers = sum(
        os.path.isdir(os.path.join(path, d))
        for d in ("extensions", "documents", "system")
    )
    return markers >= 2 or (
        os.path.isdir(os.path.join(path, "extensions"))
        and os.path.isdir(os.path.join(path, "anki_data"))
    )


def detect_kindle_mount():
    """Auto-detect a mounted Kindle USB root across Windows, macOS, and Linux."""
    candidates = []
    if sys.platform == "win32":
        for letter in "DEFGHIJKLMNOPQRSTUVWXYZ":
            p = f"{letter}:\\"
            if os.path.isdir(p):
                candidates.append(p)
    elif sys.platform == "darwin":
        volumes = "/Volumes"
        if os.path.isdir(volumes):
            preferred = os.path.join(volumes, "Kindle")
            if os.path.isdir(preferred):
                candidates.append(preferred)
            for entry in sorted(os.listdir(volumes)):
                p = os.path.join(volumes, entry)
                if p not in candidates and os.path.isdir(p):
                    candidates.append(p)
    else:
        user = os.environ.get("USER") or os.environ.get("LOGNAME") or ""
        search_roots = []
        if user:
            search_roots.extend([f"/media/{user}", f"/run/media/{user}"])
        search_roots.extend(["/media", "/run/media", "/mnt"])
        for root in search_roots:
            if not os.path.isdir(root):
                continue
            preferred = os.path.join(root, "Kindle")
            if os.path.isdir(preferred) and preferred not in candidates:
                candidates.append(preferred)
            try:
                for entry in sorted(os.listdir(root)):
                    p = os.path.join(root, entry)
                    if p not in candidates and os.path.isdir(p):
                        candidates.append(p)
            except OSError:
                pass

    for c in candidates:
        if looks_like_kindle_root(c):
            return c
    return None


def read_lf_text(path, label):
    raw = open(path, "rb").read()
    if b"\r\n" in raw:
        raise RuntimeError(f"CRLF line endings found in {label} ({path}); strict LF required.")
    return raw.decode("utf-8")


def write_lf_text(path, text, executable=False):
    normalized = text.replace("\r\n", "\n").replace("\r", "\n")
    data = normalized.encode("utf-8")
    if b"\r\n" in data:
        raise RuntimeError(f"Refusing to write CRLF bytes to {path}")
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    with open(path, "wb") as f:
        f.write(data)
    if executable and sys.platform != "win32":
        os.chmod(path, 0o755)


def render_kual_config_xml(repo_root, dev_mode):
    src = os.path.join(repo_root, "packaging", "kual", "config.xml")
    xml_text = read_lf_text(src, "packaging/kual/config.xml")
    root = ET.fromstring(xml_text)
    if dev_mode:
        name_el = root.find("./information/name")
        id_el = root.find("./information/id")
        if name_el is None or id_el is None:
            raise RuntimeError("packaging/kual/config.xml missing <name> or <id> elements")
        name_el.text = "Kanki Dev"
        id_el.text = "kanki-dev"
        rendered = '<?xml version="1.0" encoding="UTF-8"?>\n' + ET.tostring(
            root, encoding="unicode"
        ) + "\n"
    else:
        rendered = xml_text
    # Self-verify parsed XML
    check = ET.fromstring(rendered)
    expected_id = "kanki-dev" if dev_mode else "kanki"
    if check.findtext("./information/id") != expected_id:
        raise RuntimeError(f"Rendered config.xml id mismatch (expected {expected_id!r})")
    return rendered


def render_kual_menu_json(repo_root, dev_mode):
    src = os.path.join(repo_root, "packaging", "kual", "menu.json")
    json_text = read_lf_text(src, "packaging/kual/menu.json")
    doc = json.loads(json_text)
    if dev_mode:
        doc["items"][0]["name"] = "Kanki Dev (Anki Flashcards)"
        doc["items"][0]["items"][0]["name"] = "Launch Kanki Dev"
        rendered = json.dumps(doc, indent=4) + "\n"
    else:
        rendered = json_text
    # Self-verify JSON and launcher action
    parsed = json.loads(rendered)
    action = parsed["items"][0]["items"][0]["action"]
    if action != "./kanki.sh":
        raise RuntimeError(f"Unexpected KUAL menu action: {action!r}")
    return rendered


def render_kual_launcher_sh(repo_root):
    src = os.path.join(repo_root, "packaging", "kual", "kanki.sh")
    text = read_lf_text(src, "packaging/kual/kanki.sh")
    if "sed -i" in text:
        raise RuntimeError("packaging/kual/kanki.sh must never contain 'sed -i'!")
    return text


def render_kmc_scriptlet(repo_root, dev_mode):
    src = os.path.join(repo_root, "packaging", "kmc", "Kanki.sh")
    text = read_lf_text(src, "packaging/kmc/Kanki.sh")
    if "sed -i" in text:
        raise RuntimeError("packaging/kmc/Kanki.sh must never contain 'sed -i'!")
    if dev_mode:
        text = text.replace("# Name: Kanki\n", "# Name: Kanki Dev\n", 1)
        text = text.replace(
            "/mnt/us/extensions/kanki/kanki.sh",
            "/mnt/us/extensions/kanki-dev/kanki.sh",
            1,
        )
    expected_target = (
        "/mnt/us/extensions/kanki-dev/kanki.sh"
        if dev_mode
        else "/mnt/us/extensions/kanki/kanki.sh"
    )
    if expected_target not in text:
        raise RuntimeError(f"Rendered KMC scriptlet missing expected target {expected_target}")
    if "sed -i" in text:
        raise RuntimeError("Rendered KMC scriptlet must never self-modify via 'sed -i'!")
    return text


def detect_existing_collections(target_root):
    """Detect existing anki_data / anki_data_test directories that contain files."""
    found = {}
    for name in COLLECTION_DIR_NAMES:
        col_dir = os.path.join(target_root, name)
        snap = snapshot_directory_hashes(col_dir)
        if snap:
            found[name] = snap
    return found


def verify_existing_backup(backup_dir, target_root, detected_collections):
    """Verify backup_dir is a real local backup outside target_root matching all critical DB/WAL/SHM files."""
    if not os.path.isdir(backup_dir):
        raise RuntimeError(f"--backup-verified path does not exist or is not a directory: {backup_dir}")
    if is_subpath(backup_dir, target_root):
        raise RuntimeError(
            f"--backup-verified path ({backup_dir}) must be outside target Kindle mount ({target_root})!"
        )

    all_backup_files = snapshot_directory_hashes(backup_dir)
    if not all_backup_files:
        raise RuntimeError(f"--backup-verified directory is empty: {backup_dir}")

    verified_files = 0
    for col_name, src_files in detected_collections.items():
        # Every SQLite DB / WAL / SHM sidecar present on device must match SHA-256 in backup
        required_rels = [
            rel for rel in src_files
            if os.path.basename(rel) in COLLECTION_CRITICAL_FILES
        ]
        if not required_rels:
            # Non-empty collection directory without standard DB filename: require at least all files matched
            required_rels = list(src_files.keys())

        for rel in required_rels:
            src_size, src_hash = src_files[rel]
            candidate_a = os.path.join(backup_dir, col_name, *rel.split("/"))
            candidate_b = (
                os.path.join(backup_dir, *rel.split("/"))
                if len(detected_collections) == 1
                else None
            )
            matched = None
            for cand in (candidate_a, candidate_b):
                if cand and os.path.isfile(cand):
                    if sha256_file(cand) == src_hash:
                        matched = cand
                        break
            if not matched:
                raise RuntimeError(
                    f"Backup verification FAILED: missing or mismatched SHA-256 for "
                    f"{col_name}/{rel} ({src_size} B, sha256={src_hash[:12]}...) in {backup_dir}"
                )
            verified_files += 1
    return verified_files


def create_and_verify_backup(backup_dir, target_root, detected_collections, dry_run=False):
    """Copy every detected collection directory (incl. -wal/-shm) to backup_dir and SHA-256 verify."""
    if is_subpath(backup_dir, target_root):
        raise RuntimeError(
            f"--create-backup path ({backup_dir}) must be outside target Kindle mount ({target_root})!"
        )
    if dry_run:
        total_files = sum(len(v) for v in detected_collections.values())
        print(
            f"[DRY-RUN] Would back up {len(detected_collections)} collection dir(s) "
            f"({total_files} files) -> {backup_dir} and verify SHA-256 checksums."
        )
        return total_files

    os.makedirs(backup_dir, exist_ok=True)
    manifest_lines = []
    verified_count = 0
    for col_name, src_files in sorted(detected_collections.items()):
        src_root = os.path.join(target_root, col_name)
        dst_root = os.path.join(backup_dir, col_name)
        for rel, (src_size, src_hash) in sorted(src_files.items()):
            src_file = os.path.join(src_root, *rel.split("/"))
            dst_file = os.path.join(dst_root, *rel.split("/"))
            os.makedirs(os.path.dirname(dst_file), exist_ok=True)
            shutil.copy2(src_file, dst_file)
            dst_hash = sha256_file(dst_file)
            if dst_hash != src_hash:
                raise RuntimeError(
                    f"Backup SHA-256 mismatch for {col_name}/{rel}: "
                    f"expected {src_hash}, got {dst_hash}"
                )
            manifest_lines.append(f"{dst_hash}  {col_name}/{rel}  ({src_size} B)")
            verified_count += 1

    manifest_path = os.path.join(backup_dir, "SHA256SUMS.txt")
    write_lf_text(manifest_path, "\n".join(manifest_lines) + "\n")
    print(f"[PASS] Created & SHA-256 verified backup ({verified_count} files) -> {backup_dir}")
    return verified_count


def copy_clean_views(src_views, dst_views, dry_run=False):
    """Deploy views/ excluding any private user_fonts/anthropic directories."""
    planned = []
    for root, dirs, files in os.walk(src_views):
        dirs[:] = sorted(d for d in dirs if d not in EXCLUDED_VIEW_DIRS)
        for fname in sorted(files):
            if fname in EXCLUDED_FILENAMES:
                continue
            full = os.path.join(root, fname)
            rel = os.path.relpath(full, src_views)
            planned.append((full, os.path.join(dst_views, rel)))

    if dry_run:
        print(f"[DRY-RUN] Would deploy {len(planned)} view files -> {dst_views} (excluding {sorted(EXCLUDED_VIEW_DIRS)})")
        return len(planned)

    if os.path.exists(dst_views):
        shutil.rmtree(dst_views)
    os.makedirs(dst_views, exist_ok=True)
    for src_f, dst_f in planned:
        os.makedirs(os.path.dirname(dst_f), exist_ok=True)
        shutil.copy2(src_f, dst_f)
    return len(planned)


def parse_args(argv=None):
    repo_default = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    parser = argparse.ArgumentParser(
        description="Safely deploy Kanki (KUAL extension + KMC scriptlet) to a Kindle PW3."
    )
    mode_group = parser.add_mutually_exclusive_group()
    mode_group.add_argument(
        "--prod",
        action="store_true",
        help="Deploy production Kanki to extensions/kanki + documents/Kanki.sh (collection_dir=/mnt/us/anki_data) [default].",
    )
    mode_group.add_argument(
        "--dev",
        action="store_true",
        help="Deploy isolated Kanki Dev to extensions/kanki-dev + documents/Kanki_Dev.sh (collection_dir=/mnt/us/anki_data_test).",
    )
    parser.add_argument(
        "--target",
        default=None,
        help="Explicit Kindle USB mount directory (overrides OS auto-detection).",
    )
    parser.add_argument(
        "--binary",
        default=None,
        help="Path to stripped ARMEL ELF binary (default: <repo>/build/kanki-armel).",
    )
    parser.add_argument(
        "--repo-root",
        default=repo_default,
        help=argparse.SUPPRESS,
    )
    backup_group = parser.add_mutually_exclusive_group()
    backup_group.add_argument(
        "--backup-verified",
        default=None,
        metavar="BACKUP_DIR",
        help="Path to an existing local backup directory (required when anki_data* collections exist at --target).",
    )
    backup_group.add_argument(
        "--create-backup",
        default=None,
        metavar="BACKUP_DIR",
        help="Create and SHA-256 verify a full local backup of detected anki_data* collections before deploying.",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Validate inputs, backup guard, and templates without writing any files.",
    )
    return parser.parse_args(argv)


def main(argv=None):
    args = parse_args(argv)
    dev_mode = bool(args.dev)
    mode_label = "DEV (extensions/kanki-dev -> /mnt/us/anki_data_test)" if dev_mode else "PROD (extensions/kanki -> /mnt/us/anki_data)"

    print("==========================================================")
    print("  Kanki — Cross-Platform Safe Kindle PW3 Deployer")
    print(f"  Mode: {mode_label}")
    if args.dry_run:
        print("  DRY-RUN: enabled (0 device writes)")
    print("==========================================================")

    repo_root = os.path.abspath(args.repo_root)
    binary_path = os.path.abspath(args.binary or os.path.join(repo_root, "build", "kanki-armel"))
    views_path = os.path.join(repo_root, "views")

    # 1. Validate binary & required repository assets
    if not os.path.isfile(binary_path):
        print(f"[ERROR] ARMEL binary not found: {binary_path}", file=sys.stderr)
        print("        Run 'python tools/download_artifact.py' or build via Docker first.", file=sys.stderr)
        return 1
    with open(binary_path, "rb") as f:
        if f.read(4) != b"\x7fELF":
            print(f"[ERROR] {binary_path} is not a valid ELF binary!", file=sys.stderr)
            return 1
    if not os.path.isfile(os.path.join(views_path, "card.html")):
        print(f"[ERROR] views/card.html missing under {views_path}", file=sys.stderr)
        return 1

    # 2. Pre-render & validate all KUAL + KMC templates before touching target
    kual_xml = render_kual_config_xml(repo_root, dev_mode)
    kual_json = render_kual_menu_json(repo_root, dev_mode)
    kual_sh = render_kual_launcher_sh(repo_root)
    kmc_sh = render_kmc_scriptlet(repo_root, dev_mode)

    license_files = ("LICENSE", "NOTICE", "THIRD_PARTY_LICENSES.md")
    license_texts = {
        name: read_lf_text(os.path.join(repo_root, name), name)
        for name in license_files
    }

    # 3. Resolve target Kindle mount
    target_root = os.path.abspath(args.target) if args.target else detect_kindle_mount()
    if not target_root:
        print(
            "[ERROR] Could not auto-detect a mounted Kindle USB root. "
            "Connect your Kindle PW3 in USB mode or pass --target <mount_dir>.",
            file=sys.stderr,
        )
        return 1
    if not os.path.isdir(target_root):
        print(f"[ERROR] Target directory does not exist: {target_root}", file=sys.stderr)
        return 1
    print(f"[OK] Target Kindle root: {target_root}")

    # 4. RED-LINE DATA SAFETY: Fingerprint all existing collection directories & enforce backup guard
    collections_before = detect_existing_collections(target_root)
    if collections_before:
        detected_summary = ", ".join(
            f"{name} ({len(files)} files)" for name, files in sorted(collections_before.items())
        )
        print(f"[GUARD] Existing Kindle collections detected: {detected_summary}")
        if args.create_backup:
            try:
                create_and_verify_backup(
                    os.path.abspath(args.create_backup),
                    target_root,
                    collections_before,
                    dry_run=args.dry_run,
                )
            except RuntimeError as exc:
                print(f"[ERROR] {exc}", file=sys.stderr)
                return 2
        elif args.backup_verified:
            try:
                verified_n = verify_existing_backup(
                    os.path.abspath(args.backup_verified),
                    target_root,
                    collections_before,
                )
                print(
                    f"[PASS] Pre-deploy backup verified ({verified_n} critical DB/WAL/SHM file(s) "
                    f"matched SHA-256 in {os.path.abspath(args.backup_verified)})."
                )
            except RuntimeError as exc:
                print(f"[ERROR] {exc}", file=sys.stderr)
                return 2
        else:
            print(
                "[BLOCKED] Refusing to deploy while existing anki_data / anki_data_test "
                "collections are present without a verified local backup!",
                file=sys.stderr,
            )
            print(
                "          Re-run with EITHER:\n"
                "            --create-backup <local_dir>    (copies & SHA-256 verifies collections first)\n"
                "            --backup-verified <local_dir>  (verifies an existing local backup)",
                file=sys.stderr,
            )
            return 2
    else:
        print("[INFO] No existing anki_data / anki_data_test collections detected at target.")

    # 5. Compute deployment layout (never touches anki_data* or user_fonts/)
    ext_name = "kanki-dev" if dev_mode else "kanki"
    kmc_name = "Kanki_Dev.sh" if dev_mode else "Kanki.sh"
    collection_dir = "/mnt/us/anki_data_test" if dev_mode else "/mnt/us/anki_data"

    ext_dir = os.path.join(target_root, "extensions", ext_name)
    docs_dir = os.path.join(target_root, "documents")
    kmc_path = os.path.join(docs_dir, kmc_name)
    target_bin = os.path.join(ext_dir, "kanki-armel")
    target_views = os.path.join(ext_dir, "views")
    target_ini = os.path.join(ext_dir, "config.ini")
    user_fonts_dir = os.path.join(ext_dir, "user_fonts")

    user_fonts_before = snapshot_directory_hashes(user_fonts_dir)
    ini_exists = os.path.isfile(target_ini)
    ini_hash_before = sha256_file(target_ini) if ini_exists else None

    if args.dry_run:
        print(f"[DRY-RUN] Would deploy KUAL extension -> {ext_dir}")
        print(f"          - binary: {target_bin} ({os.path.getsize(binary_path)} B)")
        print("          - KUAL manifests: config.xml, menu.json, kanki.sh (strict LF)")
        print("          - legal notices: LICENSE, NOTICE, THIRD_PARTY_LICENSES.md")
        copy_clean_views(views_path, target_views, dry_run=True)
        print(f"[DRY-RUN] Would deploy non-self-modifying KMC scriptlet -> {kmc_path}")
        if ini_exists:
            print(f"[DRY-RUN] Would PRESERVE existing {target_ini} untouched.")
        else:
            print(f"[DRY-RUN] Would create default {target_ini} (collection_dir={collection_dir}).")
        if user_fonts_before:
            print(f"[DRY-RUN] Would PRESERVE existing {user_fonts_dir} ({len(user_fonts_before)} files) untouched.")
        print("[PASS] Dry-run validation succeeded with 0 files modified.")
        return 0

    # 6. Execute deployment writes
    os.makedirs(ext_dir, exist_ok=True)
    os.makedirs(docs_dir, exist_ok=True)

    shutil.copy2(binary_path, target_bin)
    if sys.platform != "win32":
        os.chmod(target_bin, 0o755)
    print(f"[OK] Deployed binary -> {target_bin} ({os.path.getsize(target_bin)} B)")

    views_count = copy_clean_views(views_path, target_views, dry_run=False)
    print(f"[OK] Deployed views ({views_count} files, private user_fonts excluded) -> {target_views}")

    write_lf_text(os.path.join(ext_dir, "config.xml"), kual_xml)
    write_lf_text(os.path.join(ext_dir, "menu.json"), kual_json)
    write_lf_text(os.path.join(ext_dir, "kanki.sh"), kual_sh, executable=True)
    for name, text in license_texts.items():
        write_lf_text(os.path.join(ext_dir, name), text)
    print(f"[OK] Deployed KUAL manifests, launcher & legal notices -> {ext_dir}")

    write_lf_text(kmc_path, kmc_sh, executable=True)
    print(f"[OK] Deployed non-self-modifying KMC scriptlet -> {kmc_path}")

    if ini_exists:
        print(f"[OK] Preserved existing {target_ini} untouched (user hkey & settings kept).")
    else:
        write_lf_text(target_ini, build_default_config_ini(collection_dir))
        print(f"[OK] Created default config (empty hkey, collection_dir={collection_dir}) -> {target_ini}")

    # 7. Post-deploy integrity verification
    if ini_exists and sha256_file(target_ini) != ini_hash_before:
        raise RuntimeError(f"FATAL: Existing {target_ini} changed unexpectedly!")

    if user_fonts_before:
        user_fonts_after = snapshot_directory_hashes(user_fonts_dir)
        if user_fonts_after != user_fonts_before:
            raise RuntimeError(f"FATAL: Existing {user_fonts_dir} was modified!")
        print(f"[PASS] Preserved existing user_fonts/ ({len(user_fonts_before)} files, SHA-256 verified).")

    if collections_before:
        collections_after = detect_existing_collections(target_root)
        if collections_after != collections_before:
            raise RuntimeError("FATAL: Existing Kindle collection directory changed during deploy!")
        print("[PASS] All existing anki_data* collections verified 100% UNTOUCHED (0-byte modification).")

    print("\n[SUCCESS] Deployment complete!")
    print("Next steps on Kindle PW3:")
    print("  1. Safely eject USB mass storage.")
    print(f"  2. Launch via KUAL ('{'Kanki Dev' if dev_mode else 'Kanki'}') or Library scriptlet ('{kmc_name}').")
    print(f"  3. Review logs at /mnt/us/extensions/{ext_name}/logs/kanki.log.")
    print("==========================================================")
    return 0


if __name__ == "__main__":
    sys.exit(main())
